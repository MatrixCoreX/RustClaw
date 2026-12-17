use super::*;
use rusqlite::params;

#[test]
fn terminal_channel_task_is_durably_claimed_and_retried() {
    let manager = r2d2_sqlite::SqliteConnectionManager::memory();
    let pool = r2d2::Pool::builder()
        .max_size(1)
        .build(manager)
        .expect("pool");
    let db = pool.get().expect("db");
    db.execute_batch(
        "CREATE TABLE tasks (
            task_id TEXT PRIMARY KEY, user_key TEXT, channel TEXT NOT NULL,
            payload_json TEXT NOT NULL, status TEXT NOT NULL, result_json TEXT,
            chat_id INTEGER DEFAULT 1, external_chat_id TEXT, external_user_id TEXT
         );",
    )
    .expect("tasks");
    ensure_channel_delivery_outbox_schema(&db).expect("schema");
    db.execute(
        "INSERT INTO tasks(task_id,user_key,channel,payload_json,status) VALUES (?1, 'key', 'telegram', ?2, 'running')",
        params![
            "task-1",
            serde_json::json!({"channel_ingress":{"schema_version":1}}).to_string()
        ],
    )
    .expect("insert");
    db.execute(
        "UPDATE tasks SET status = 'succeeded' WHERE task_id = 'task-1'",
        [],
    )
    .expect("terminal");
    drop(db);

    let first = claim_due_channel_terminal_delivery(&pool, 100, 30, TerminalDeliveryLane::Text)
        .expect("claim")
        .expect("due");
    assert_eq!(first.task_id, "task-1");
    finish_channel_terminal_delivery(&pool, &first, false, Some(10), Some("temporary"), 101)
        .expect("retry");
    assert!(
        claim_due_channel_terminal_delivery(&pool, 110, 30, TerminalDeliveryLane::Text)
            .expect("claim retry")
            .is_none()
    );
    let second = claim_due_channel_terminal_delivery(&pool, 111, 30, TerminalDeliveryLane::Text)
        .expect("claim retry")
        .expect("due retry");
    assert_eq!(second.attempt_count, 2);
    finish_channel_terminal_delivery(&pool, &second, true, None, None, 112).expect("complete");
    assert!(
        claim_due_channel_terminal_delivery(&pool, 1_000, 30, TerminalDeliveryLane::Text)
            .expect("claim complete")
            .is_none()
    );
}

#[test]
fn ui_and_non_ingress_tasks_do_not_enter_channel_outbox() {
    let db = rusqlite::Connection::open_in_memory().expect("db");
    db.execute_batch(
        "CREATE TABLE tasks (
            task_id TEXT PRIMARY KEY, user_key TEXT, channel TEXT NOT NULL,
            payload_json TEXT NOT NULL, status TEXT NOT NULL
         );",
    )
    .expect("tasks");
    ensure_channel_delivery_outbox_schema(&db).expect("schema");
    db.execute(
        "INSERT INTO tasks VALUES ('ui-1', 'key', 'ui', ?1, 'succeeded')",
        params![serde_json::json!({"channel_ingress":{"schema_version":1}}).to_string()],
    )
    .expect("ui");
    db.execute(
        "INSERT INTO tasks VALUES ('schedule-1', 'key', 'telegram', '{}', 'succeeded')",
        [],
    )
    .expect("schedule");
    let count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM channel_terminal_delivery_outbox",
            [],
            |row| row.get(0),
        )
        .expect("count");
    assert_eq!(count, 0);
}

#[test]
fn scheduled_delivery_is_committed_with_the_result_and_failure_updates_only_its_own_history() {
    let manager = r2d2_sqlite::SqliteConnectionManager::memory();
    let pool = r2d2::Pool::builder().max_size(1).build(manager).unwrap();
    let mut db = pool.get().unwrap();
    db.execute_batch(
        r#"CREATE TABLE tasks (task_id TEXT PRIMARY KEY, user_key TEXT, channel TEXT,
            payload_json TEXT, status TEXT, result_json TEXT,
            chat_id INTEGER DEFAULT 1, external_chat_id TEXT, external_user_id TEXT);
         CREATE TABLE scheduled_job_runs (task_id TEXT PRIMARY KEY, result_json TEXT);
         INSERT INTO tasks(task_id,user_key,channel,payload_json,status,result_json) VALUES ('scheduled','key','wechat','{}','running',NULL);
         INSERT INTO tasks(task_id,user_key,channel,payload_json,status,result_json) VALUES ('preview','key','ui','{}','running',NULL);
         INSERT INTO tasks(task_id,user_key,channel,payload_json,status,result_json) VALUES ('legacy','key','wechat',
            '{"channel_ingress":{"schema_version":1}}','running',NULL);
         INSERT INTO tasks(task_id,user_key,channel,payload_json,status,result_json) VALUES ('staged-cancel','key','wechat',
            '{"channel_ingress":{"schema_version":1}}','running',NULL);
         INSERT INTO scheduled_job_runs VALUES ('scheduled',
            '{"task_success":true,"notification":{"delivery_owner":"terminal_outbox","delivery_status":"pending"}}');
         INSERT INTO scheduled_job_runs VALUES ('preview',
            '{"task_success":true,"notification":{"delivery_owner":"terminal_outbox","delivery_status":"preview_only"}}');
         INSERT INTO scheduled_job_runs VALUES ('staged-cancel',
            '{"task_success":false,"notification":{"delivery_owner":"terminal_outbox","delivery_status":"pending"}}');
         INSERT INTO scheduled_job_runs VALUES ('legacy','{}');"#,
    )
    .unwrap();
    ensure_channel_delivery_outbox_schema(&db).unwrap();

    let count = |conn: &rusqlite::Connection| -> i64 {
        conn.query_row(
            "SELECT count(*) FROM channel_terminal_delivery_outbox",
            [],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert_eq!(count(&db), 0);
    {
        let tx = db.transaction().unwrap();
        tx.execute(
            "UPDATE tasks SET status='succeeded' WHERE task_id='scheduled'",
            [],
        )
        .unwrap();
        assert_eq!(count(&tx), 1);
        tx.rollback().unwrap();
    }
    assert_eq!(count(&db), 0);
    db.execute(
        "UPDATE tasks SET status=CASE WHEN task_id='staged-cancel' THEN 'canceled'
         ELSE 'succeeded' END,result_json='{}'",
        [],
    )
    .unwrap();
    assert_eq!(count(&db), 1);
    drop(db);

    let claimed = claim_due_channel_terminal_delivery(&pool, 10, 30, TerminalDeliveryLane::Text)
        .unwrap()
        .unwrap();
    assert_eq!(claimed.task_id, "scheduled");
    finish_channel_terminal_delivery(
        &pool,
        &claimed,
        false,
        None,
        Some("channel_delivery_confirmation_required"),
        11,
    )
    .unwrap();
    let db = pool.get().unwrap();
    let status: String = db
        .query_row(
            "SELECT json_extract(result_json,'$.notification.delivery_status')
         FROM scheduled_job_runs WHERE task_id='scheduled'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(status, "query_required");
}

#[test]
fn scheduled_timeout_enqueues_only_the_registered_runs_with_failure_notifications() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE tasks(task_id TEXT PRIMARY KEY,user_key TEXT,channel TEXT,payload_json TEXT,
                            status TEXT,result_json TEXT);
         CREATE TABLE scheduled_job_runs(task_id TEXT PRIMARY KEY,result_json TEXT);",
    )
    .unwrap();
    ensure_channel_delivery_outbox_schema(&db).unwrap();
    for (id, channel, notify, initial) in [
        ("recovery-timeout", "wechat", true, "running"),
        ("notifications-disabled", "wechat", false, "running"),
        ("preview", "ui", true, "running"),
        ("already-terminal", "wechat", true, "timeout"),
    ] {
        let payload = serde_json::json!({
            "schedule_triggered": true, "schedule_notify_failure": notify,
        });
        db.execute(
            "INSERT INTO tasks VALUES(?1,'owner',?2,?3,?4,NULL)",
            params![id, channel, payload.to_string(), initial],
        )
        .unwrap();
        db.execute("INSERT INTO scheduled_job_runs VALUES(?1,'{}')", [id])
            .unwrap();
        db.execute(
            "UPDATE tasks SET status='timeout',result_json='{}' WHERE task_id=?1",
            [id],
        )
        .unwrap();
    }
    let queued: String = db
        .query_row(
            "SELECT group_concat(task_id) FROM channel_terminal_delivery_outbox",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(queued, "recovery-timeout");
    let disabled: String = db
        .query_row(
            "SELECT json_extract(result_json,'$.notification.delivery_status')
         FROM scheduled_job_runs WHERE task_id='notifications-disabled'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(disabled, "disabled");
}

#[test]
fn media_claim_leaves_text_capacity_for_another_conversation_and_preserves_order() {
    let state = crate::AppState::test_default_with_fixture_provider().with_seeded_db_schema();
    let pool = &state.core.db;
    let db = pool.get().unwrap();
    ensure_channel_delivery_outbox_schema(&db).unwrap();
    for (task, chat, result) in [
        ("video", "one", r#"{"artifacts":[{"kind":"video"}]}"#),
        ("same-chat-text", "one", r#"{"text":"after video"}"#),
        ("independent-text", "two", r#"{"text":"scheduled report"}"#),
    ] {
        db.execute(
            "INSERT INTO tasks(task_id,user_id,chat_id,user_key,channel,external_chat_id,kind,
              payload_json,status,result_json,created_at,updated_at)
             VALUES(?1,1,1,'owner','wechat',?2,'ask',?3,'succeeded',?4,'1','1')",
            params![
                task,
                chat,
                r#"{"channel_ingress":{"schema_version":1}}"#,
                result
            ],
        )
        .unwrap();
    }
    drop(db);
    let claim = |lane| claim_due_channel_terminal_delivery(pool, 1, 30, lane).unwrap();
    let video = claim(TerminalDeliveryLane::Artifacts).unwrap();
    assert_eq!(video.task_id, "video");
    let text = claim(TerminalDeliveryLane::Text).unwrap();
    assert_eq!(text.task_id, "independent-text");
    assert!(claim(TerminalDeliveryLane::Text).is_none());
    finish_channel_terminal_delivery(pool, &video, true, None, None, 2).unwrap();
    assert_eq!(
        claim(TerminalDeliveryLane::Text).unwrap().task_id,
        "same-chat-text"
    );
}
