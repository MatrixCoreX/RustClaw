use super::*;
use crate::AppState;

#[test]
fn batch_parts_preserve_order_missing_entries_and_receipt_integrity() {
    let (state, _, _) = fixture();
    let db = state.core.db.get().unwrap();
    let original = part(&db, "part-0".into()).unwrap().receipt.unwrap();
    let keys = (0..128)
        .rev()
        .map(|index| format!("batch-{index}"))
        .collect::<Vec<_>>();
    for key in keys.iter().skip(1) {
        let mut receipt = original.clone();
        receipt.idempotency_key = key.clone();
        receipt.delivery_id = format!("delivery-part:{key}");
        save_receipt(&db, &receipt).unwrap();
    }
    let batch = parts(&db, &keys).unwrap();
    assert_eq!(batch.len(), 128);
    for (index, entry) in batch.iter().enumerate() {
        assert_eq!(
            serde_json::to_value(entry).unwrap(),
            serde_json::to_value(part(&db, keys[index].clone()).unwrap()).unwrap()
        );
    }
    assert!(batch[0].receipt.is_none());
    assert!(parts(&db, &[String::new()]).is_err());
    db.execute(
        "UPDATE channel_delivery_receipts SET receipt_digest='corrupt' WHERE idempotency_key=?1",
        [&keys[1]],
    )
    .unwrap();
    assert!(parts(&db, &keys)
        .err()
        .unwrap()
        .to_string()
        .contains("integrity_mismatch"));
}

#[test]
fn inspection_reuses_read_snapshot_across_concurrent_wal_callback() {
    let (state, id, _) = fixture();
    struct TestDirectory(std::path::PathBuf);
    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = TestDirectory(
        std::env::temp_dir().join(format!("delivery-snapshot-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("receipts.db");
    state
        .core
        .db
        .get()
        .unwrap()
        .execute("VACUUM INTO ?1", [path.to_str().unwrap()])
        .unwrap();
    let db = Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA query_only=ON;")
        .unwrap();
    let before = inspect(&db, &id, 10).unwrap();
    let tx = db.unchecked_transaction().unwrap();
    let previous_parent = part(&tx, "parent".into()).unwrap();
    let mut next_parent = previous_parent.receipt.unwrap();
    let mut next_child = part(&tx, "part-1".into()).unwrap().receipt.unwrap();
    std::thread::spawn(move || {
        let mut writer = Connection::open(path).unwrap();
        let update = writer.transaction().unwrap();
        for receipt in [&mut next_parent, &mut next_child] {
            receipt.status = ChannelDeliveryStatus::Read;
            receipt.provider_message_ids = vec![format!("provider:{}", receipt.idempotency_key)];
            receipt.parts.clear();
            receipt.error_code = None;
            receipt.message_key = None;
            receipt.diagnostic_id = None;
            receipt.updated_at_ts = 20;
            save_receipt(&update, receipt).unwrap();
        }
        update.commit().unwrap();
    })
    .join()
    .unwrap();
    assert_eq!(inspect(&tx, &id, 20).unwrap(), before);
    tx.commit().unwrap();
    let after = inspect(&db, &id, 20).unwrap();
    assert_eq!(after["status"], "read");
    assert_ne!(after["snapshot_digest"], before["snapshot_digest"]);
    assert!(db.is_autocommit());
}

fn fixture() -> (AppState, String, claw_core::types::AuthIdentity) {
    let state = AppState::test_default_with_fixture_provider().with_seeded_db_schema();
    state.seed_test_auth_identity("delivery-owner", "admin");
    let identity = crate::resolve_auth_identity_by_key(&state, "delivery-owner")
        .unwrap()
        .unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let db = state.core.db.get().unwrap();
    crate::repo::channel_delivery_outbox::ensure_channel_delivery_outbox_schema(&db).unwrap();
    ensure_channel_delivery_receipt_schema(&db).unwrap();
    db.execute("INSERT INTO tasks(task_id,user_id,chat_id,user_key,principal_id,channel,kind,payload_json,status,created_at,updated_at) VALUES (?1,1,2,'delivery-owner',?2,'wechat','ask','{}','succeeded','1','1')",params![id,identity.principal_id]).unwrap();
    db.execute(
        "UPDATE tasks SET external_user_id='one',external_chat_id='two' WHERE task_id=?1",
        [&id],
    )
    .unwrap();
    db.execute("INSERT INTO channel_bindings(channel,external_user_id,external_chat_id,user_key,bound_at,updated_at) VALUES ('wechat','one','two','delivery-owner','1','1')",[]).unwrap();
    for (key, delivery_id, status, error) in [
        (
            "parent".to_string(),
            format!("delivery:{id}:terminal"),
            ChannelDeliveryStatus::Partial,
            Some("channel.provider.transport"),
        ),
        (
            "part-0".to_string(),
            "delivery-part:one".to_string(),
            ChannelDeliveryStatus::Accepted,
            None,
        ),
        (
            "part-1".to_string(),
            "delivery-part:two".to_string(),
            ChannelDeliveryStatus::Failed,
            Some("channel.provider.transport"),
        ),
    ] {
        let r = ChannelDeliveryReceipt {
            schema_version: 1,
            delivery_id: delivery_id.clone(),
            idempotency_key: key.clone(),
            channel: claw_core::types::ChannelKind::Wechat,
            adapter: "wechat_ilink".into(),
            status,
            provider_message_ids: vec![],
            parts: if status == ChannelDeliveryStatus::Partial {
                vec![
                    claw_core::channel_delivery::ChannelDeliveryPartReceipt {
                        part_index: 0,
                        status: ChannelDeliveryStatus::Accepted,
                        provider_message_id: None,
                        error_code: None,
                    },
                    claw_core::channel_delivery::ChannelDeliveryPartReceipt {
                        part_index: 1,
                        status: ChannelDeliveryStatus::Failed,
                        provider_message_id: None,
                        error_code: Some("channel.provider.transport".into()),
                    },
                ]
            } else {
                vec![]
            },
            error_code: error.map(str::to_owned),
            message_key: error.map(|_| "channel.error.delivery_failed".into()),
            diagnostic_id: error.map(|_| "delivery:fixture".into()),
            provider_error_code: None,
            retryable: false,
            updated_at_ts: 1,
        };
        save_receipt(&db, &r).unwrap();
        db.execute("INSERT INTO channel_delivery_dispatch_claims VALUES (?1,?2,'wechat','wechat_ilink','receipt_recorded',NULL,0,1,1,1)",params![key,delivery_id]).unwrap();
    }
    db.execute_batch("CREATE TABLE channel_delivery_part_plans(idempotency_key TEXT PRIMARY KEY,plan_json TEXT,task_id TEXT,part_keys_json TEXT);").unwrap();
    db.execute("INSERT INTO channel_delivery_part_plans VALUES ('parent','{}',?1,'[\"part-0\",\"part-1\"]')",[&id]).unwrap();
    drop(db);
    (state, id, identity)
}

fn decision(db: &Connection, id: &str, operation: Operation) -> Decision {
    Decision {
        operation,
        snapshot_digest: inspect(db, id, 10).unwrap()["snapshot_digest"]
            .as_str()
            .unwrap()
            .into(),
        decision_id: uuid::Uuid::new_v4(),
        confirmed_duplicate_risk: true,
    }
}

#[test]
fn inspection_is_bounded_private_and_does_not_grant_or_retry() {
    let (state, id, _) = fixture();
    let db = state.core.db.get().unwrap();
    let view = inspect(&db, &id, 10).unwrap();
    assert_eq!(view["status"], "query_required");
    assert_eq!(view["unknown_count"], 1);
    assert_eq!(view["accepted_count"], 1);
    assert!(!view.to_string().contains("part-0"));
    assert!(!exists(&db, "channel_delivery_reconciliations").unwrap());
}

#[test]
fn scheduled_retry_reuses_the_registered_delivery_and_keeps_accepted_parts() {
    let (state, id, identity) = fixture();
    let mut db = state.core.db.get().unwrap();
    db.execute(
        "INSERT INTO scheduled_job_runs
             (run_id,job_id,task_id,thread_ref,task_status,result_json,started_at,created_at,updated_at)
         VALUES ('fixture-run','fixture-job',?1,'fixture-thread','succeeded',
                 json_object('task_success',json('true'),'notification',json_object(
                     'delivery_owner','terminal_outbox','delivery_status','query_required')), '1','1','1')",
        [&id],
    ).unwrap();
    db.execute(
        "UPDATE channel_delivery_dispatch_claims SET delivery_id=?1 WHERE idempotency_key='parent'",
        [format!("delivery:{id}:schedule-terminal")],
    )
    .unwrap();
    let mut parent = part(&db, "parent".into()).unwrap().receipt.unwrap();
    parent.delivery_id = format!("delivery:{id}:schedule-terminal");
    save_receipt(&db, &parent).unwrap();
    let inspection = inspect(&db, &id, 10).unwrap();
    assert_eq!(inspection["status"], "query_required");
    let mut retry = decision(&db, &id, Operation::RetryUnknown);
    retry.confirmed_duplicate_risk = false;
    assert_eq!(
        reconcile(&mut db, &id, &identity, &retry, 10)
            .unwrap_err()
            .to_string(),
        "delivery_duplicate_risk_confirmation_required"
    );
    retry.confirmed_duplicate_risk = true;
    assert_eq!(
        reconcile(&mut db, &id, &identity, &retry, 10).unwrap()["status"],
        "queued"
    );
    let (status, notification, queue): (String, String, String) = db.query_row(
        "SELECT tasks.status,json_extract(r.result_json,'$.notification.delivery_status'),o.state
         FROM tasks JOIN scheduled_job_runs r USING(task_id)
         JOIN channel_terminal_delivery_outbox o USING(task_id) WHERE task_id=?1",
        [&id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).unwrap();
    assert_eq!(
        (status.as_str(), notification.as_str(), queue.as_str()),
        ("succeeded", "pending", "pending")
    );
    assert!(accepted(&part(&db, "part-0".into()).unwrap()));
}

#[test]
fn missing_delivery_evidence_is_not_an_infinite_pending_queue() {
    let (state, id, _) = fixture();
    let db = state.core.db.get().unwrap();
    db.execute("DELETE FROM channel_delivery_dispatch_claims", [])
        .unwrap();
    let before = db.total_changes();
    assert_eq!(inspect(&db, &id, 10).unwrap()["status"], "unavailable");
    assert_eq!(db.total_changes(), before, "inspection must stay read-only");
    for (queue_state, lease, expected) in [
        ("pending", 0, "pending"),
        ("dispatching", 20, "in_progress"),
        ("dispatching", 5, "pending"),
        ("completed", 0, "unavailable"),
        ("failed", 0, "unavailable"),
    ] {
        db.execute(
            "INSERT INTO channel_terminal_delivery_outbox(task_id,state,lease_expires_at_ts,created_at_ts,updated_at_ts)
             VALUES (?1,?2,?3,1,1) ON CONFLICT(task_id) DO UPDATE SET state=excluded.state,lease_expires_at_ts=excluded.lease_expires_at_ts",
            params![id, queue_state, lease],
        ).unwrap();
        let view = inspect(&db, &id, 10).unwrap();
        assert_eq!(view["status"], expected, "queue state {queue_state}");
        assert_eq!(view["can_reconcile"], false);
        assert!(view.get("snapshot_digest").is_none());
    }
    db.execute("DELETE FROM channel_terminal_delivery_outbox", [])
        .unwrap();
    db.execute("UPDATE tasks SET status='running' WHERE task_id=?1", [&id])
        .unwrap();
    assert_eq!(inspect(&db, &id, 10).unwrap()["status"], "pending");
}

#[test]
fn multipart_task_projection_follows_real_provider_callbacks_not_stale_child_receipts() {
    use claw_core::{channel_delivery::ChannelDeliveryPartReceipt, types::ChannelKind};
    let state = AppState::test_default_with_fixture_provider().with_seeded_db_schema();
    let id = uuid::Uuid::new_v4().to_string();
    let mut parent = ChannelDeliveryReceipt {
        schema_version: 1,
        delivery_id: format!("delivery:{id}:terminal"),
        idempotency_key: "callback-parent".into(),
        channel: ChannelKind::Whatsapp,
        adapter: "whatsapp_cloud".into(),
        status: ChannelDeliveryStatus::Accepted,
        provider_message_ids: vec!["wamid.first".into(), "wamid.second".into()],
        parts: vec![],
        error_code: None,
        message_key: None,
        diagnostic_id: None,
        provider_error_code: None,
        retryable: false,
        updated_at_ts: 1,
    };
    let db = state.core.db.get().unwrap();
    ensure_channel_delivery_receipt_schema(&db).unwrap();
    for index in 0..2 {
        let mut child = parent.clone();
        child.idempotency_key = format!("callback-part-{index}");
        child.delivery_id = format!("delivery-part:{index}");
        child.provider_message_ids.clear();
        child.parts = vec![ChannelDeliveryPartReceipt {
            part_index: 0,
            status: ChannelDeliveryStatus::Accepted,
            provider_message_id: Some(parent.provider_message_ids[index].clone()),
            error_code: None,
        }];
        record_channel_delivery_receipt_in_db(&db, &child).unwrap();
        parent.parts.push(ChannelDeliveryPartReceipt {
            part_index: index as u32,
            ..child.parts[0].clone()
        });
    }
    record_channel_delivery_receipt_in_db(&db, &parent).unwrap();
    db.execute("INSERT INTO channel_delivery_dispatch_claims VALUES ('callback-parent',?1,'whatsapp','whatsapp_cloud','receipt_recorded',NULL,0,1,1,1)", [&parent.delivery_id]).unwrap();
    db.execute_batch("CREATE TABLE channel_delivery_part_plans(idempotency_key TEXT PRIMARY KEY,plan_json TEXT,task_id TEXT,part_keys_json TEXT);").unwrap();
    db.execute("INSERT INTO channel_delivery_part_plans VALUES ('callback-parent','{}',?1,'[\"callback-part-0\",\"callback-part-1\"]')", [&id]).unwrap();
    for (index, status, expected) in [
        (0, WhatsappDeliveryEventStatus::Delivered, "accepted"),
        (1, WhatsappDeliveryEventStatus::Delivered, "delivered"),
        (0, WhatsappDeliveryEventStatus::Read, "delivered"),
        (1, WhatsappDeliveryEventStatus::Read, "read"),
    ] {
        record_whatsapp_cloud_provider_status_in_db(
            &db,
            &parent.provider_message_ids[index],
            status,
            10 + index as u64,
            None,
            true,
        )
        .unwrap();
        assert_eq!(inspect(&db, &id, 20).unwrap()["status"], expected);
    }
    for index in 0..2 {
        assert_eq!(
            load_channel_delivery_receipt_from_db(&db, &format!("callback-part-{index}"))
                .unwrap()
                .unwrap()
                .status,
            ChannelDeliveryStatus::Accepted
        );
    }
    ensure_decision_schema(&db).unwrap();
    db.execute("INSERT INTO channel_delivery_reconciliations VALUES (?1,'decision','owner','digest','confirm_received','snapshot',1,'[1]')", [&id]).unwrap();
    let view = inspect(&db, &id, 20).unwrap();
    assert_eq!(
        view["status"], "read",
        "real provider proof supersedes manual confirmation"
    );
    assert_eq!(view["user_confirmation_recorded"], true);
}

#[test]
fn inspection_without_delivery_tables_stays_unavailable_and_read_only() {
    let db = Connection::open_in_memory().unwrap();
    assert_eq!(
        inspect(&db, "missing", 10).unwrap()["status"],
        "unavailable"
    );
    assert_eq!(db.total_changes(), 0);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn explicit_retry_preserves_accepted_prefix_and_is_idempotent_and_fenced() {
    let (state, id, identity) = fixture();
    let mut db = state.core.db.get().unwrap();
    let d = decision(&db, &id, Operation::RetryUnknown);
    let before = load_channel_delivery_receipt_from_db(&db, "part-0").unwrap();
    assert_eq!(
        reconcile(&mut db, &id, &identity, &d, 10).unwrap()["status"],
        "queued"
    );
    assert_eq!(
        load_channel_delivery_receipt_from_db(&db, "part-0").unwrap(),
        before
    );
    assert!(
        load_channel_delivery_receipt_from_db(&db, "part-1")
            .unwrap()
            .unwrap()
            .retryable
    );
    assert_eq!(
        reconcile(&mut db, &id, &identity, &d, 11).unwrap()["status"],
        "already_recorded"
    );
    let mut stale = d;
    stale.decision_id = uuid::Uuid::new_v4();
    assert_eq!(
        reconcile(&mut db, &id, &identity, &stale, 12)
            .unwrap_err()
            .to_string(),
        "delivery_snapshot_changed"
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM channel_delivery_reconciliations",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}

#[test]
fn user_confirmation_is_not_provider_delivery_proof() {
    let (state, id, identity) = fixture();
    let mut db = state.core.db.get().unwrap();
    let d = decision(&db, &id, Operation::ConfirmReceived);
    let result = reconcile(&mut db, &id, &identity, &d, 10).unwrap();
    assert_eq!(result["provider_delivery_proof"], false);
    assert_eq!(inspect(&db, &id, 11).unwrap()["status"], "user_confirmed");
    let receipt = load_channel_delivery_receipt_from_db(&db, "part-1")
        .unwrap()
        .unwrap();
    assert_eq!(receipt.status, ChannelDeliveryStatus::Accepted);
    assert!(receipt.provider_message_ids.is_empty());
    assert_eq!(
        db.query_row(
            "SELECT part_indexes_json FROM channel_delivery_reconciliations",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "[1]"
    );
}

#[test]
fn ambiguous_transport_is_never_an_ordinary_retry_even_when_marked_retryable() {
    let (state, id, identity) = fixture();
    let mut db = state.core.db.get().unwrap();
    let mut receipt = load_channel_delivery_receipt_from_db(&db, "part-1")
        .unwrap()
        .unwrap();
    receipt.retryable = true;
    save_receipt(&db, &receipt).unwrap();
    assert_eq!(inspect(&db, &id, 10).unwrap()["retryable_count"], 0);
    let d = decision(&db, &id, Operation::RetryFailed);
    assert_eq!(
        reconcile(&mut db, &id, &identity, &d, 10)
            .unwrap_err()
            .to_string(),
        "delivery_no_eligible_parts"
    );
}

#[test]
fn provider_proof_and_all_accepted_parts_do_not_offer_parent_only_retries() {
    let (state, id, identity) = fixture();
    let mut db = state.core.db.get().unwrap();
    for key in ["part-0", "part-1"] {
        let mut r = load_channel_delivery_receipt_from_db(&db, key)
            .unwrap()
            .unwrap();
        r.status = ChannelDeliveryStatus::Delivered;
        r.error_code = None;
        r.message_key = None;
        r.diagnostic_id = None;
        r.provider_message_ids = vec![format!("provider-{key}")];
        save_receipt(&db, &r).unwrap();
    }
    let view = inspect(&db, &id, 10).unwrap();
    assert_eq!(view["status"], "delivered");
    assert_eq!(view["can_reconcile"], false);
    let d = decision(&db, &id, Operation::RetryUnknown);
    assert_eq!(
        reconcile(&mut db, &id, &identity, &d, 10)
            .unwrap_err()
            .to_string(),
        "delivery_no_eligible_parts"
    );
}

#[test]
fn risk_confirmation_and_current_authorization_are_required() {
    let (state, id, mut identity) = fixture();
    let mut db = state.core.db.get().unwrap();
    let mut d = decision(&db, &id, Operation::RetryUnknown);
    d.confirmed_duplicate_risk = false;
    assert_eq!(
        reconcile(&mut db, &id, &identity, &d, 10)
            .unwrap_err()
            .to_string(),
        "delivery_duplicate_risk_confirmation_required"
    );
    d.confirmed_duplicate_risk = true;
    identity.principal_id = "other".into();
    assert_eq!(
        reconcile(&mut db, &id, &identity, &d, 10)
            .unwrap_err()
            .to_string(),
        "task_delivery_unauthorized"
    );
    db.execute(
        "UPDATE auth_keys SET enabled=0 WHERE user_key='delivery-owner'",
        [],
    )
    .unwrap();
    identity.principal_id = db
        .query_row(
            "SELECT principal_id FROM tasks WHERE task_id=?1",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        reconcile(&mut db, &id, &identity, &d, 10)
            .unwrap_err()
            .to_string(),
        "task_delivery_unauthorized"
    );
}

#[test]
fn channel_unbinding_between_inspection_and_decision_revokes_recovery() {
    let (state, id, identity) = fixture();
    let mut db = state.core.db.get().unwrap();
    let d = decision(&db, &id, Operation::RetryUnknown);
    db.execute("DELETE FROM channel_bindings", []).unwrap();
    assert_eq!(
        reconcile(&mut db, &id, &identity, &d, 10)
            .unwrap_err()
            .to_string(),
        "task_delivery_unauthorized"
    );
}

#[test]
fn an_active_send_cannot_be_reconciled_and_deletion_cleans_the_audit() {
    let (state, id, identity) = fixture();
    let mut db = state.core.db.get().unwrap();
    db.execute("UPDATE channel_delivery_dispatch_claims SET state='dispatching',lease_token='fixture',lease_expires_at_ts=99 WHERE idempotency_key='parent'",[]).unwrap();
    let d = decision(&db, &id, Operation::RetryUnknown);
    assert_eq!(
        reconcile(&mut db, &id, &identity, &d, 10)
            .unwrap_err()
            .to_string(),
        "delivery_dispatch_active"
    );
    db.execute("UPDATE channel_delivery_dispatch_claims SET state='query_required',lease_expires_at_ts=0 WHERE idempotency_key='parent'",[]).unwrap();
    let d = decision(&db, &id, Operation::ConfirmReceived);
    reconcile(&mut db, &id, &identity, &d, 10).unwrap();
    db.execute("DELETE FROM tasks WHERE task_id=?1", [id])
        .unwrap();
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM channel_delivery_reconciliations",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

fn interrupted_batch(db: &Connection, keep_accepted: bool) {
    db.execute(
        "DELETE FROM channel_delivery_receipts WHERE ?1=0 OR idempotency_key!='part-0'",
        [keep_accepted],
    )
    .unwrap();
    db.execute("DELETE FROM channel_delivery_dispatch_claims WHERE idempotency_key != 'parent' AND (?1=0 OR idempotency_key!='part-0')", [keep_accepted]).unwrap();
    db.execute("UPDATE channel_delivery_dispatch_claims SET state='query_required' WHERE idempotency_key='parent'", []).unwrap();
}

#[test]
fn interrupted_batch_requires_explicit_owner_decision_and_skips_accepted() {
    let (state, id, identity) = fixture();
    let mut db = state.core.db.get().unwrap();
    interrupted_batch(&db, true);
    let v = inspect(&db, &id, 10).unwrap();
    assert_eq!(v["unstarted_count"], 1);
    assert_eq!(v["can_reconcile"], true);
    let mut retry = decision(&db, &id, Operation::RetryUnknown);
    retry.confirmed_duplicate_risk = false;
    assert!(reconcile(&mut db, &id, &identity, &retry, 10).is_err());
    retry.confirmed_duplicate_risk = true;
    let result = reconcile(&mut db, &id, &identity, &retry, 10).unwrap();
    assert_eq!(result["changed_part_count"], 1);
    assert_eq!(result["status"], "queued");
    assert_eq!(inspect(&db, &id, 11).unwrap()["accepted_count"], 1);
    assert!(part(&db, "part-1".into()).unwrap().receipt.is_none());
    assert_eq!(
        reconcile(&mut db, &id, &identity, &retry, 11).unwrap()["status"],
        "already_recorded"
    );
}

#[test]
fn interrupted_batch_confirmation_does_not_invent_provider_receipts() {
    let (state, id, identity) = fixture();
    let mut db = state.core.db.get().unwrap();
    interrupted_batch(&db, false);
    let confirm = decision(&db, &id, Operation::ConfirmReceived);
    let retry = decision(&db, &id, Operation::RetryUnknown);
    assert_eq!(
        reconcile(&mut db, &id, &identity, &confirm, 10).unwrap()["status"],
        "confirmed"
    );
    let v = inspect(&db, &id, 11).unwrap();
    assert_eq!(v["status"], "user_confirmed");
    assert_eq!(v["can_reconcile"], false);
    assert_eq!(v["accepted_count"], 0);
    assert!(reconcile(&mut db, &id, &identity, &retry, 12).is_err());
    assert_eq!(
        db.query_row("SELECT count(*) FROM channel_delivery_receipts", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap(),
        0
    );
}

#[test]
fn fresh_snapshot_cannot_restart_an_already_queued_retry() {
    let (state, id, identity) = fixture();
    let mut db = state.core.db.get().unwrap();
    let d = decision(&db, &id, Operation::RetryUnknown);
    reconcile(&mut db, &id, &identity, &d, 10).unwrap();
    db.execute("UPDATE channel_terminal_delivery_outbox SET next_attempt_at_ts=500,attempt_count=2 WHERE task_id=?1", [&id]).unwrap();
    let view = inspect(&db, &id, 11).unwrap();
    assert_eq!(view["status"], "pending");
    assert_eq!(view["can_reconcile"], false);
    let again = decision(&db, &id, Operation::RetryFailed);
    assert_eq!(
        reconcile(&mut db, &id, &identity, &again, 12)
            .unwrap_err()
            .to_string(),
        "delivery_dispatch_active"
    );
    let next: i64 = db
        .query_row(
            "SELECT next_attempt_at_ts FROM channel_terminal_delivery_outbox WHERE task_id=?1",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(next, 500);
    db.execute(
        "UPDATE channel_terminal_delivery_outbox SET state='failed' WHERE task_id=?1",
        [&id],
    )
    .unwrap();
    assert_eq!(inspect(&db, &id, 13).unwrap()["can_reconcile"], true);
}

#[test]
fn legacy_schedule_is_read_only_and_requires_matching_dispatch_evidence() {
    let (state, id, _) = fixture();
    let db = state.core.db.get().unwrap();
    db.execute(
        "INSERT INTO scheduled_job_runs
         (run_id,job_id,task_id,thread_ref,task_status,result_json,started_at,created_at,updated_at)
         VALUES ('old','fixture-job',?1,'fixture-thread','succeeded',?2,'1','1','1')",
        params![
            id,
            r#"{"notification":{"delivery_status":"query_required"}}"#
        ],
    )
    .unwrap();
    db.execute("UPDATE channel_delivery_dispatch_claims SET delivery_id='other' WHERE idempotency_key='parent'", []).unwrap();
    assert_eq!(inspect(&db, &id, 10).unwrap()["status"], "unavailable");
    db.execute(
        "UPDATE channel_delivery_dispatch_claims SET delivery_id=?1, state='receipt_recorded' WHERE idempotency_key='parent'",
        [format!("delivery:{id}:schedule-terminal")],
    ).unwrap();
    db.execute_batch("PRAGMA query_only=ON").unwrap();
    let view = inspect(&db, &id, 10).unwrap();
    assert_eq!(view["status"], "query_required");
    assert_eq!(view["can_reconcile"], false);
    assert!(view.get("snapshot_digest").is_none());
    db.execute_batch("PRAGMA query_only=OFF").unwrap();
    db.execute(
        "INSERT INTO scheduled_job_runs
         (run_id,job_id,task_id,thread_ref,task_status,result_json,started_at,created_at,updated_at)
         VALUES ('new','fixture-job-2',?1,'fixture-thread','succeeded','{}','2','2','2')",
        [&id],
    )
    .unwrap();
    assert_eq!(inspect(&db, &id, 10).unwrap()["status"], "unavailable");
}

#[test]
fn wechat_refusal_needs_new_context_and_owner_decision() {
    let (state, id, identity) = fixture();
    let mut db = state.core.db.get().unwrap();
    db.execute(
        "UPDATE tasks SET payload_json='{\"schedule_triggered\":true}' WHERE task_id=?1",
        [&id],
    )
    .unwrap();
    db.execute("INSERT INTO scheduled_job_runs (run_id,job_id,task_id,thread_ref,task_status,result_json,started_at,created_at,updated_at) VALUES ('run','job',?1,'thread','succeeded','{\"notification\":{\"delivery_owner\":\"terminal_outbox\"}}','1','1','1')",[&id]).unwrap();
    db.execute("DELETE FROM channel_delivery_part_plans", [])
        .unwrap();
    let mut r = part(&db, "parent".into()).unwrap().receipt.unwrap();
    r.delivery_id = format!("delivery:{id}:schedule-terminal");
    r.status = ChannelDeliveryStatus::Failed;
    r.parts.clear();
    r.error_code = Some("channel.provider.not_accepted".into());
    r.provider_error_code = Some("-2".into());
    r.updated_at_ts = 5;
    db.execute(
        "UPDATE channel_delivery_dispatch_claims SET delivery_id=?1 WHERE idempotency_key='parent'",
        [&r.delivery_id],
    )
    .unwrap();
    save_receipt(&db, &r).unwrap();
    let inbound = |db: &Connection, at: i64, account: &str, token: &str| {
        let payload = json!({"channel_ingress":{"reply_target":{"external_id":"one"},"account_id":account,"context_token":token}});
        db.execute("INSERT INTO tasks(task_id,user_id,chat_id,user_key,principal_id,channel,external_user_id,kind,payload_json,status,created_at,updated_at) VALUES (?1,1,2,'delivery-owner',?2,'wechat','one','ask',?3,'succeeded',?4,?4)",params![uuid::Uuid::new_v4().to_string(),identity.principal_id,payload.to_string(),at.to_string()]).unwrap();
    };
    inbound(&db, 2, "a", "old");
    inbound(&db, 6, "a", "old");
    assert_eq!(inspect(&db, &id, 10).unwrap()["retryable_count"], 0);
    inbound(&db, 7, "b", "foreign");
    let d = decision(&db, &id, Operation::RetryFailed);
    assert!(reconcile(&mut db, &id, &identity, &d, 10).is_err());
    inbound(&db, 8, "a", "new");
    let view = inspect(&db, &id, 10).unwrap();
    assert_eq!(view["retryable_count"], 1);
    assert!(!view.to_string().contains("foreign"));
    let d = decision(&db, &id, Operation::RetryFailed);
    assert_eq!(
        reconcile(&mut db, &id, &identity, &d, 10).unwrap()["status"],
        "queued"
    );
    assert_eq!(
        reconcile(&mut db, &id, &identity, &d, 11).unwrap()["status"],
        "already_recorded"
    );
}
