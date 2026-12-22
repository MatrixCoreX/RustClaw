use super::*;
use claw_core::channel_delivery::ChannelDeliverySource;

#[tokio::test]
async fn scheduled_wechat_delivery_follows_task_commit_and_reuses_receipt() {
    use axum::{routing::post, Router};
    use rusqlite::params;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    let mut state = AppState::test_default_with_fixture_provider().with_seeded_db_schema();
    state.seed_test_auth_identity("schedule-fixture-owner", "user");
    let identity = crate::resolve_auth_identity_by_key(&state, "schedule-fixture-owner")
        .unwrap()
        .unwrap();
    let mut record = record("running", None);
    record.task.task_id = Uuid::new_v4().to_string();
    record.task.user_key = Some(identity.user_key);
    record.task.channel = "wechat".into();
    record.owner_principal_id = Some(identity.principal_id);
    let payload = json!({
        "channel": "wechat", "context_token": "fixture-context", "external_user_id": "peer",
        "schedule_triggered": true, "schedule_job_id": "mock-job", "automation_run_id": "mock-run"
    });
    record.task.payload_json = payload.to_string();
    {
        let db = state.core.db.get().unwrap();
        crate::repo::channel_delivery_outbox::ensure_channel_delivery_outbox_schema(&db).unwrap();
        crate::repo::ensure_channel_delivery_receipt_schema(&db).unwrap();
        crate::scheduled_run_contract::ensure_scheduled_run_terminal_sync(&db).unwrap();
        db.execute_batch(include_str!("../scheduled_run_receipt_sync.sql"))
            .unwrap();
        db.execute(
            "INSERT INTO tasks(task_id,user_id,chat_id,user_key,principal_id,channel,kind,
                payload_json,status,created_at,updated_at,lease_owner,claim_attempt,external_chat_id)
             VALUES (?1,1,2,?2,?3,'wechat','ask',?4,'running','1','1',?5,1,'peer')",
            params![
                record.task.task_id, record.task.user_key, record.owner_principal_id,
                record.task.payload_json, state.worker.worker_id,
            ],
        ).unwrap();
        db.execute(
            "INSERT INTO scheduled_job_runs(run_id,job_id,task_id,thread_ref,task_status,
                started_at,created_at,updated_at)
             VALUES ('mock-run','mock-job',?1,'mock-thread','running','1','1','1')",
            [&record.task.task_id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO tasks(task_id,user_id,chat_id,user_key,channel,external_chat_id,kind,
                payload_json,status,result_json,created_at,updated_at)
             VALUES ('mock-video',1,3,?1,'wechat','other-peer','ask',?2,'succeeded',?3,'1','1')",
            params![
                record.task.user_key,
                r#"{"channel_ingress":{"schema_version":1}}"#,
                r#"{"artifacts":[{"kind":"video"}]}"#,
            ],
        )
        .unwrap();
    }
    let media_claim = crate::repo::claim_due_channel_terminal_delivery(
        &state.core.db,
        1,
        30,
        crate::repo::TerminalDeliveryLane::Artifacts,
    )
    .unwrap()
    .unwrap();
    assert_eq!(media_claim.task_id, "mock-video");
    let messages = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = messages.clone();
    let router = Router::new().route(
        "/ilink/bot/sendmessage",
        post(move |Json(body): Json<Value>| {
            let captured = captured.clone();
            async move {
                captured.lock().unwrap().push(body);
                Json(json!({"ret": 0}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    state.channels.wechat_send_config = Some(crate::channel_send::WechatSendConfig {
        api_base_url: url.clone(),
        cdn_base_url: url,
        bot_token: "fixture-token".into(),
        wechat_uin_base64: None,
        sk_route_tag: None,
        text_chunk_chars: 1600,
    });
    crate::worker::stage_schedule_delivery(&state, &record.task, &payload, true).unwrap();
    assert!(crate::repo::claim_due_channel_terminal_delivery(
        &state.core.db,
        1,
        30,
        crate::repo::TerminalDeliveryLane::Text
    )
    .unwrap()
    .is_none());
    crate::repo::update_task_success(
        &state,
        &record.task.task_id,
        record.task.claim_attempt,
        r#"{"text":"scheduled fixture result"}"#,
    )
    .unwrap();
    let claim = crate::repo::claim_due_channel_terminal_delivery(
        &state.core.db,
        2,
        30,
        crate::repo::TerminalDeliveryLane::Text,
    )
    .unwrap()
    .unwrap();
    let record = crate::repo::get_task_delivery_record(&state, &claim.task_id)
        .unwrap()
        .unwrap();
    let request = ChannelTaskDeliveryRequest::daemon(ChannelDeliverySource::BackgroundCompletion);
    for _ in 0..2 {
        let sent = deliver_loaded_terminal_task(&state, &record, &request)
            .await
            .unwrap();
        assert!(sent.accepted);
        assert_eq!(
            sent.receipt.unwrap().delivery_id,
            format!("delivery:{}:schedule-terminal", claim.task_id)
        );
    }
    let messages = messages.lock().unwrap();
    assert_eq!(messages.len(), 1);
    let text = messages[0]["msg"]["item_list"][0]["text_item"]["text"]
        .as_str()
        .unwrap();
    assert!(text.contains("scheduled fixture result"));
    assert!(text.contains("mock-job"));
    let db = state.core.db.get().unwrap();
    let status: (String, String) = db
        .query_row(
            "SELECT task_status,json_extract(result_json,'$.notification.delivery_status')
         FROM scheduled_job_runs WHERE task_id=?1",
            [&claim.task_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        (status.0.as_str(), status.1.as_str()),
        ("succeeded", "accepted")
    );
    let media_state: String = db
        .query_row(
            "SELECT state FROM channel_terminal_delivery_outbox WHERE task_id=?1",
            [&media_claim.task_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(media_state, "dispatching");
    server.abort();
}

fn record(status: &str, result_json: Option<Value>) -> TaskDeliveryRecord {
    let payload = serde_json::json!({
        "channel_ingress": {
            "schema_version": 1,
            "channel": "telegram",
            "adapter": "telegram_bot",
            "account_id": "bot-main",
            "external_user_id": "1",
            "external_chat_id": "2",
            "reply_target": {"kind": "chat", "external_id": "2"},
            "locale": "zh-CN"
        }
    });
    TaskDeliveryRecord {
        task: crate::ClaimedTask {
            claim_attempt: 1,
            task_id: "terminal-task".to_string(),
            user_id: 1,
            chat_id: 2,
            user_key: Some("key".to_string()),
            channel: "telegram".to_string(),
            external_user_id: Some("1".to_string()),
            external_chat_id: Some("2".to_string()),
            kind: "ask".to_string(),
            payload_json: payload.to_string(),
        },
        owner_principal_id: Some("principal-fixture".to_string()),
        status: status.to_string(),
        result_json,
        error_text: Some("private provider detail".to_string()),
    }
}

#[test]
fn successful_terminal_delivery_waits_when_artifact_handles_are_unresolved() {
    let record = record(
        "succeeded",
        Some(serde_json::json!({
            "messages": [
                "done\n- 原创图片：IMAGE_FILE:artifact:task/task-1/image-1"
            ]
        })),
    );
    assert!(super::waiting_for_task_artifact_materialization(
        &record,
        &TaskStatus::Succeeded
    ));
}

#[test]
fn successful_terminal_content_prefers_structured_messages() {
    let state = AppState::test_default_with_fixture_provider();
    let record = record(
        "succeeded",
        Some(serde_json::json!({
            "messages": ["first", "second"],
            "text": "fallback"
        })),
    );
    let payload: Value = serde_json::from_str(&record.task.payload_json).unwrap();
    let (text, notice, _) =
        terminal_delivery_content(&state, &record, &payload, TaskStatus::Succeeded);
    assert_eq!(text, "first\n\nsecond");
    assert!(notice.is_none());
}

#[test]
fn failed_terminal_content_uses_common_locale_not_raw_error() {
    let state = AppState::test_default_with_fixture_provider();
    let record = record("failed", None);
    let payload: Value = serde_json::from_str(&record.task.payload_json).unwrap();
    let (text, notice, _) =
        terminal_delivery_content(&state, &record, &payload, TaskStatus::Failed);
    assert_eq!(text, "请求未能完成，请重试。");
    assert!(!text.contains("private provider detail"));
    let notice = notice.expect("failure notice");
    assert_eq!(notice.error_code.as_deref(), Some("task.failed"));
    assert_eq!(notice.message_key, "channel.task.failed");
    assert!(notice.retryable);
}

#[test]
fn confirmed_quota_terminal_content_is_english_without_generic_failure_wrapping() {
    let state = AppState::test_default_with_fixture_provider();
    let lifecycle = quota_lifecycle();
    for locale in ["zh-CN", "en-US", "ja", "es", "und"] {
        let record = record(
            "failed",
            Some(serde_json::json!({"task_lifecycle": lifecycle})),
        );
        let mut payload: Value = serde_json::from_str(&record.task.payload_json).unwrap();
        payload["channel_ingress"]["locale"] = serde_json::json!(locale);
        let (text, notice, _) =
            terminal_delivery_content(&state, &record, &payload, TaskStatus::Failed);
        assert_eq!(text, "API quota exhausted. Task terminated.");
        assert!(notice.is_none());
    }
}

#[test]
fn quota_words_or_nonquota_machine_fields_do_not_select_the_fixed_notice() {
    let state = AppState::test_default_with_fixture_provider();
    let quota = quota_lifecycle();
    for result in [
        None,
        Some(serde_json::json!({"text":"API quota exhausted. Task terminated."})),
    ] {
        let record = record("failed", result);
        let payload: Value = serde_json::from_str(&record.task.payload_json).unwrap();
        let (text, notice, _) =
            terminal_delivery_content(&state, &record, &payload, TaskStatus::Failed);
        assert_ne!(text, "API quota exhausted. Task terminated.");
        assert!(notice.is_some());
    }
    for (field, value) in [
        ("/state", serde_json::json!("waiting")),
        ("/reason_code", serde_json::json!("provider_unavailable")),
        ("/retryable", serde_json::json!(true)),
        (
            "/provider_status/status_code",
            serde_json::json!("rate_limited"),
        ),
        (
            "/provider_status/external_provider_blocked",
            serde_json::json!(false),
        ),
    ] {
        let mut lifecycle = quota.clone();
        *lifecycle.pointer_mut(field).unwrap() = value;
        let record = record(
            "failed",
            Some(serde_json::json!({"task_lifecycle":lifecycle})),
        );
        let payload: Value = serde_json::from_str(&record.task.payload_json).unwrap();
        let (text, notice, _) =
            terminal_delivery_content(&state, &record, &payload, TaskStatus::Failed);
        assert_ne!(text, "API quota exhausted. Task terminated.");
        assert!(notice.is_some());
    }
}

fn quota_lifecycle() -> Value {
    serde_json::json!({
        "schema_version": 1,
        "state": "failed",
        "reason_code": claw_core::provider_failure_policy::PROVIDER_QUOTA_TERMINATED,
        "retryable": false,
        "provider_status": {
            "status_code": "quota_exhausted",
            "external_provider_blocked": true
        }
    })
}

#[test]
fn failed_terminal_content_delivers_sanitized_protocol_failure_reason() {
    let state = AppState::test_default_with_fixture_provider();
    let record = record(
        "failed",
        Some(serde_json::json!({
            "request_id": "media-1",
            "status": "error",
            "text": "",
            "error_text": "转写引擎在当前平台不可用。 token=private-value",
            "extra": {
                "schema_version": 1,
                "source_skill": "media_download",
                "status": "error",
                "error_code": "dependency_unavailable",
                "message_key": "media_download.error.dependency_unavailable",
                "retryable": false
            }
        })),
    );
    let payload: Value = serde_json::from_str(&record.task.payload_json).unwrap();

    let (text, notice, _) =
        terminal_delivery_content(&state, &record, &payload, TaskStatus::Failed);

    assert!(text.starts_with("请求未能完成，请重试。"));
    assert!(text.contains("转写引擎在当前平台不可用"));
    assert!(!text.contains("token="));
    assert!(!text.contains("private-value"));
    assert!(!text.contains("private provider detail"));
    let notice = notice.expect("failure notice");
    assert_eq!(notice.error_code.as_deref(), Some("task.failed"));
    assert_eq!(
        notice.params.get("reason_code").map(String::as_str),
        Some("dependency_unavailable")
    );
    assert!(notice.params.get("failure_message_key").is_none());
    assert!(!notice.retryable);
    assert!(notice.next_actions.is_empty());
    notice.validate().expect("notice should remain valid");
}

#[test]
fn daemon_request_rejects_schedule_and_proactive_sources() {
    for source in [
        ChannelDeliverySource::ScheduledTask,
        ChannelDeliverySource::ProactiveNotice,
    ] {
        let request = ChannelTaskDeliveryRequest::daemon(source);
        assert!(request.validate().is_err());
    }
}

#[test]
fn terminal_content_projection_separates_text_and_media_without_rewriting_tokens() {
    let full = "result text\nIMAGE_FILE:/tmp/result.png\nVIDEO_URL:https://example.test/v.mp4";
    assert_eq!(
        project_terminal_delivery_content(full, ChannelTaskDeliveryContent::TextOnly),
        "result text"
    );
    assert_eq!(
        project_terminal_delivery_content(full, ChannelTaskDeliveryContent::MediaOnly),
        "IMAGE_FILE:/tmp/result.png\nVIDEO_URL:https://example.test/v.mp4"
    );
    assert_eq!(
        project_terminal_delivery_content(full, ChannelTaskDeliveryContent::Full),
        full
    );
}

#[test]
fn interrupted_terminal_content_uses_shared_resume_notice() {
    let state = AppState::test_default_with_fixture_provider();
    let record = record(
        "failed",
        Some(serde_json::json!({"resume_context": {"resume_context_id": "ctx-1"}})),
    );
    let payload: Value = serde_json::from_str(&record.task.payload_json).unwrap();
    let (text, notice, _) =
        terminal_delivery_content(&state, &record, &payload, TaskStatus::Failed);
    assert!(text.contains("直接回复"));
    assert!(!text.contains("private provider detail"));
    let notice = notice.expect("resume notice");
    assert_eq!(
        notice.error_code.as_deref(),
        Some("task.resume_interrupted")
    );
    assert_eq!(notice.message_key, "channel.task.resume_interrupted");
    assert!(notice.retryable);
}

#[test]
fn delivery_authorization_uses_the_current_bound_key_and_allows_key_rotation() {
    let state = AppState::test_default_with_fixture_provider().with_seeded_db_schema();
    state.seed_test_auth_identity("key", "user");
    let identity = crate::resolve_auth_identity_by_key(&state, "key")
        .expect("identity lookup")
        .expect("identity");
    crate::repo::bind_channel_identity(&state, "telegram", Some("1"), Some("2"), "key")
        .unwrap()
        .expect("owned channel binding");
    let mut record = record("succeeded", Some(serde_json::json!({"text": "done"})));
    record.owner_principal_id = Some(identity.principal_id.clone());
    let payload: Value = serde_json::from_str(&record.task.payload_json).expect("payload");

    let mut headers = HeaderMap::new();
    headers.insert(
        claw_core::product_identity::AUTH_KEY_HEADER,
        "key".parse().expect("key header"),
    );
    assert!(authorized_delivery_request(
        &state, &headers, &record, &payload
    ));

    headers.insert(
        claw_core::product_identity::AUTH_KEY_HEADER,
        "other".parse().expect("other header"),
    );
    assert!(!authorized_delivery_request(
        &state, &headers, &record, &payload
    ));

    let db = state.core.db.get().expect("db connection");
    db.execute(
        "INSERT INTO auth_keys(user_key, role, enabled, created_at, principal_id)
         VALUES ('rotated-key', 'user', 1, '2', ?1)",
        [&identity.principal_id],
    )
    .expect("insert rotated key");
    db.execute("INSERT INTO credential_bindings(binding_id,credential_digest,principal_id,status,created_at,revoked_at)
        VALUES ('rotated-binding',?1,?2,'active','2',NULL)",
        rusqlite::params![crate::repo::auth::credential_digest("rotated-key"), identity.principal_id]).unwrap();
    db.execute(
        "UPDATE channel_bindings SET user_key = 'rotated-key', updated_at = '2'
         WHERE channel = 'telegram' AND external_user_id = '1' AND external_chat_id = '2'",
        [],
    )
    .expect("rotate channel binding");
    drop(db);
    headers.insert(
        claw_core::product_identity::AUTH_KEY_HEADER,
        "rotated-key".parse().expect("rotated key header"),
    );
    assert!(authorized_delivery_request(
        &state, &headers, &record, &payload
    ));
    headers.insert(
        claw_core::product_identity::AUTH_KEY_HEADER,
        "key".parse().expect("old key header"),
    );
    assert!(!authorized_delivery_request(
        &state, &headers, &record, &payload
    ));

    let db = state.core.db.get().expect("db connection");
    db.execute(
        "UPDATE auth_keys SET enabled = 0 WHERE user_key = 'rotated-key'",
        [],
    )
    .expect("disable rotated key");
    drop(db);
    headers.insert(
        claw_core::product_identity::AUTH_KEY_HEADER,
        "rotated-key".parse().expect("key header"),
    );
    assert!(!authorized_delivery_request(
        &state, &headers, &record, &payload
    ));
}

#[test]
fn delivery_scope_rejects_a_reply_target_that_does_not_match_the_ingress_peer() {
    let state = AppState::test_default_with_fixture_provider().with_seeded_db_schema();
    state.seed_test_auth_identity("key", "user");
    let identity = crate::resolve_auth_identity_by_key(&state, "key")
        .expect("identity lookup")
        .expect("identity");
    state
        .core
        .db
        .get()
        .expect("db connection")
        .execute(
            "INSERT INTO channel_bindings(
                channel, external_user_id, external_chat_id, user_key, bound_at, updated_at
             ) VALUES ('telegram', '1', '2', 'key', '1', '1')",
            [],
        )
        .expect("channel binding");
    let mut record = record("succeeded", Some(serde_json::json!({"text": "done"})));
    record.owner_principal_id = Some(identity.principal_id);
    let mut payload: Value = serde_json::from_str(&record.task.payload_json).expect("payload");
    payload["channel_ingress"]["reply_target"]["external_id"] =
        Value::String("another-chat".to_string());

    assert!(matches!(
        current_delivery_identity(&state, &record, &payload),
        Err("channel_delivery_reply_target_mismatch")
    ));
}

#[test]
fn scheduled_receipt_unknown_requires_confirmation_until_definitive_receipt() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch(r#"
        CREATE TABLE scheduled_job_runs (task_id TEXT PRIMARY KEY,result_json TEXT);
        CREATE TABLE channel_delivery_receipts (delivery_id TEXT,idempotency_key TEXT,channel TEXT,status TEXT,receipt_json TEXT);
        INSERT INTO scheduled_job_runs VALUES ('task','{"notification":{"runtime_channel":"wechat","delivery_status":"pending"}}');
        INSERT INTO channel_delivery_receipts VALUES ('delivery:task:schedule-terminal','task:schedule-terminal','wechat','failed','{"retryable":false,"error_code":"channel.provider.unknown"}');
    "#).unwrap();
    let status = || {
        db.query_row("SELECT json_extract(result_json,'$.notification.delivery_status') FROM scheduled_job_runs",[],|row|row.get::<_,String>(0)).unwrap()
    };
    for _ in 0..2 {
        db.execute_batch(include_str!("../scheduled_run_receipt_sync.sql"))
            .unwrap();
        assert_eq!(status(), "query_required");
    }
    for code in [
        "channel.provider.invalid_response",
        "channel.provider.transport",
        "channel_delivery_part_query_required",
    ] {
        db.execute("UPDATE channel_delivery_receipts SET receipt_json=json_set(receipt_json,'$.error_code',?1)",[code]).unwrap();
        assert_eq!(status(), "query_required");
    }
    db.execute("UPDATE channel_delivery_receipts SET receipt_json=json_set(receipt_json,'$.error_code','channel.provider.not_accepted')",[]).unwrap();
    assert_eq!(status(), "failed");
    db.execute("UPDATE channel_delivery_receipts SET status='accepted'", [])
        .unwrap();
    assert_eq!(status(), "accepted");
    db.execute(
        "UPDATE channel_delivery_receipts SET status='delivered'",
        [],
    )
    .unwrap();
    assert_eq!(status(), "delivered");
}
