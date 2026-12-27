use super::*;

#[test]
fn delivery_attention_includes_only_current_owner_and_unresolved_failures() -> rusqlite::Result<()>
{
    assert_eq!(
        delivery_attention_action(Some("channel_delivery_confirmation_required"), "failed"),
        "verify_receipt"
    );
    let mut db = rusqlite::Connection::open_in_memory()?;
    crate::db_init::task_read_indexes::ensure_review_schema(&db)?;
    db.execute_batch(
        "CREATE TABLE tasks(task_id TEXT,channel TEXT,status TEXT,principal_id TEXT,user_key TEXT);
         INSERT INTO tasks VALUES ('mine','wechat','succeeded','owner','key'),
             ('foreign','wechat','succeeded','other','key'),
             ('settled','wechat','succeeded','owner','key'),
             ('legacy','wechat','succeeded',NULL,'key');
         CREATE TABLE channel_terminal_delivery_outbox(task_id TEXT,state TEXT,updated_at_ts INTEGER,last_error_code TEXT);
         INSERT INTO channel_terminal_delivery_outbox VALUES
             ('mine','failed',11,'channel_delivery_scope_mismatch'),
             ('foreign','failed',11,'channel_delivery_scope_mismatch'),
             ('settled','completed',10,NULL);
         CREATE TABLE scheduled_job_runs(task_id TEXT,updated_at TEXT,result_json TEXT);",
    )?;
    let mut change = ReviewChange {
        task_id: "mine".into(),
        channel: "wechat".into(),
        updated_at: 11,
        action: "review_binding".into(),
        provider_rejected: false,
        reviewed: true,
    };
    assert!(!change_review(&mut db, "other", "key", &change)?);
    assert!(change_review(&mut db, "owner", "key", &change)?);
    let read = |db: &rusqlite::Connection| {
        attention_rows(
            db,
            "owner",
            "key",
            &DeliveryAttentionQuery::default(),
            Some("mine"),
        )
        .unwrap()
        .pop()
        .unwrap()
        .reviewed
    };
    assert!(read(&db));
    change.reviewed = false;
    assert!(change_review(&mut db, "owner", "key", &change)?);
    assert!(!read(&db));
    change.reviewed = true;
    assert!(change_review(&mut db, "owner", "key", &change)?);
    db.execute(
        "UPDATE channel_terminal_delivery_outbox SET updated_at_ts=13 WHERE task_id='mine'",
        [],
    )?;
    assert!(!read(&db));
    assert!(!change_review(&mut db, "owner", "key", &change)?);
    let failed = json!({"notification":{"delivery_status":"failed","error_code":"channel.provider.unknown"}}).to_string();
    for task in ["mine", "legacy", "settled"] {
        db.execute(
            "INSERT INTO scheduled_job_runs VALUES(?1,'10',?2)",
            rusqlite::params![task, failed],
        )?;
    }
    let rows = collect_delivery_attention(&db, "owner", "key", &DeliveryAttentionQuery::default())?;
    assert_eq!(
        rows.iter()
            .map(|row| (&*row.task_id, row.action))
            .collect::<Vec<_>>(),
        [("mine", "review_binding"), ("legacy", "verify_receipt")]
    );
    db.execute(
        "INSERT INTO scheduled_job_runs VALUES('legacy','12',?1)",
        [json!({"notification":{"delivery_status":"accepted"}}).to_string()],
    )?;
    let refreshed =
        collect_delivery_attention(&db, "owner", "key", &DeliveryAttentionQuery::default())?;
    assert_eq!(refreshed.len(), 1);
    assert_eq!(refreshed[0].task_id, "mine");
    Ok(())
}

#[test]
fn delivery_attention_pages_across_equal_times_and_keeps_old_unresolved_items(
) -> rusqlite::Result<()> {
    let db = rusqlite::Connection::open_in_memory()?;
    crate::db_init::task_read_indexes::ensure_review_schema(&db)?;
    db.execute_batch(
        "CREATE TABLE tasks(task_id TEXT,channel TEXT,status TEXT,principal_id TEXT,user_key TEXT);
         CREATE TABLE channel_terminal_delivery_outbox(task_id TEXT,state TEXT,updated_at_ts INTEGER,last_error_code TEXT);
         CREATE TABLE scheduled_job_runs(task_id TEXT,updated_at TEXT,result_json TEXT);
         INSERT INTO tasks VALUES ('old','wechat','succeeded','owner','key');
         INSERT INTO channel_terminal_delivery_outbox VALUES ('old','query_required',1,NULL);"
    )?;
    for i in 0..22 {
        let id = format!("recent-{i:02}");
        db.execute(
            "INSERT INTO tasks VALUES (?1,'wechat','succeeded','owner','key')",
            [&id],
        )?;
        db.execute(
            "INSERT INTO channel_terminal_delivery_outbox VALUES (?1,'failed',1000000,NULL)",
            [&id],
        )?;
    }
    let page = collect_delivery_attention(&db, "owner", "key", &DeliveryAttentionQuery::default())?;
    assert_eq!(page.len(), DELIVERY_ATTENTION_PAGE_SIZE + 1);
    let last = &page[DELIVERY_ATTENTION_PAGE_SIZE - 1];
    let cursor = DeliveryAttentionQuery {
        before_ts: Some(last.updated_at),
        before_task_id: Some(last.task_id.clone()),
    };
    let more = collect_delivery_attention(&db, "owner", "key", &cursor)?;
    assert_eq!(
        more.iter().map(|r| r.task_id.as_str()).collect::<Vec<_>>(),
        ["recent-20", "recent-21", "old"]
    );
    assert!(collect_delivery_attention(&db, "other", "key", &cursor)?.is_empty());
    Ok(())
}

#[test]
fn delivery_list_does_not_offer_retry_for_unknown_or_accepted_parts() {
    let mut v = json!({"status":"failed","wechat_context_refreshed":false,"can_reconcile":false,
        "retryable_count":1,"unknown_count":0,"accepted_count":0});
    assert_eq!(wechat_hint(&v), Some("refresh_context"));
    v["wechat_context_refreshed"] = json!(true);
    assert_eq!(wechat_hint(&v), None);
    v["can_reconcile"] = json!(true);
    assert_eq!(wechat_hint(&v), Some("review_retry"));
    for (field, value) in [
        ("status", json!("partial")),
        ("unknown_count", json!(1)),
        ("accepted_count", json!(1)),
        ("retryable_count", json!(0)),
        ("wechat_context_refreshed", Value::Null),
    ] {
        let mut invalid = v.clone();
        invalid[field] = value;
        assert_eq!(wechat_hint(&invalid), None);
    }
}

#[test]
fn delivery_hints_require_the_same_access_as_the_task_detail() {
    for hint in ["refresh_context", "review_retry"] {
        assert_eq!(scoped_hint(Some(hint), false), Some("result_only"));
        assert_eq!(scoped_hint(Some(hint), true), Some(hint));
    }
    assert_eq!(scoped_hint(None, false), None);
    assert_eq!(scoped_hint(None, true), None);
}
