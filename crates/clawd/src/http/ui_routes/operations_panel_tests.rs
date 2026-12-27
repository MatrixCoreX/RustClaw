use super::*;

#[test]
fn report_counts_each_task_once_and_skips_unavailable_journals() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE tasks(task_id TEXT PRIMARY KEY,created_at TEXT,updated_at TEXT,status TEXT,result_json TEXT);
    CREATE TABLE child_task_graph_nodes(parent_task_id TEXT);
    CREATE TABLE llm_cost_ledger(task_id TEXT,prompt_label TEXT,record_json TEXT);
    INSERT INTO tasks VALUES ('first',unixepoch(),unixepoch()+4,'succeeded',NULL),('bad',unixepoch(),unixepoch(),'failed','invalid');
    INSERT INTO child_task_graph_nodes VALUES ('first'),('first');
    INSERT INTO llm_cost_ledger VALUES ('first','plan','invalid'),('first','plan_repair',json_object('usage',json_object('prompt_tokens',18)));").unwrap();
    let result =
        json!({"task_journal":{"trace":{"step_results":[{"requested_action_type":"call_skill"}]}}});
    db.execute(
        "UPDATE tasks SET result_json=?1 WHERE task_id='first'",
        [result.to_string()],
    )
    .unwrap();
    let value = daily(&db).unwrap();
    for (field, n) in [
        ("total", 2),
        ("failed", 1),
        ("succeeded", 1),
        ("journals", 1),
        ("tools", 1),
        ("calls", 2),
        ("measured", 1),
        ("input", 18),
        ("repair_input", 18),
        ("parents", 1),
        ("p95_seconds", 4),
    ] {
        assert_eq!(value[field], n, "{field}");
    }
    assert!(!value.to_string().contains("first"));
}

#[test]
fn transport_tail_is_bounded_and_excludes_payloads() {
    let mut bytes = Vec::new();
    for ts in 1..=8 {
        serde_json::to_writer(
            &mut bytes,
            &json!({"ts":ts,"event_kind":"distributed_work_transport_error",
            "payload":{"network":true,"detail":"private"}}),
        )
        .unwrap();
        bytes.push(10);
    }
    let result = transitions(&bytes);
    assert_eq!(result["network"], 8);
    assert_eq!(result["events"].as_array().unwrap().len(), 5);
    assert_eq!(result["events"][0]["ts"], 8);
    assert!(!result.to_string().contains("private"));
}

#[test]
fn scheduled_delivery_counts_are_independent_and_redacted() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE tasks(task_id TEXT PRIMARY KEY,channel TEXT);
        CREATE TABLE scheduled_job_runs(task_id TEXT, started_at TEXT, task_status TEXT, result_json TEXT);
        CREATE TABLE channel_terminal_delivery_outbox(task_id TEXT PRIMARY KEY, last_error_code TEXT);
        INSERT INTO tasks VALUES('private','wechat');
        INSERT INTO channel_terminal_delivery_outbox VALUES('private','channel.provider.not_accepted');
        INSERT INTO scheduled_job_runs VALUES('private',unixepoch(),'succeeded','invalid');").unwrap();
    for (status, age, outcome) in [
        ("succeeded", 0, "accepted"),
        ("succeeded", 0, "failed"),
        ("succeeded", 0, "query_required"),
        ("succeeded", 0, "user_confirmed"),
        ("succeeded", 0, "pending"),
        ("succeeded", 0, "preview_only"),
        ("failed", 0, "failed"),
        ("succeeded", 604801, "failed"),
    ] {
        db.execute("INSERT INTO scheduled_job_runs VALUES('private',unixepoch()-?1,?2,json_object('notification',json_object('delivery_status',?3)))",
            rusqlite::params![age,status,outcome]).unwrap();
    }
    assert_eq!(
        deliveries(&db).unwrap(),
        json!({"total":4,"accepted":1,"failed":1,"confirmed":1,"uncertain":1,"wechat_rejected":1,"limited":false})
    );
}

#[test]
fn resilience_diagnostics_only_count_known_categories_and_active_waits() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE tasks(task_id TEXT PRIMARY KEY,created_at TEXT,updated_at TEXT,status TEXT,result_json TEXT);
    CREATE TABLE child_task_graph_nodes(parent_task_id TEXT);
    CREATE TABLE llm_cost_ledger(task_id TEXT,prompt_label TEXT,record_json TEXT);").unwrap();
    let wait = json!({"task_lifecycle":{"resource_budget":{"sustained_wait":true},"resume_reason":"resource_admission_wait"}});
    for (n, (status, data)) in [
        (
            "failed",
            json!({"failure_detail":{"category":"provider","trace":"private"}}),
        ),
        ("failed", json!({"failure_detail":{"category":"private"}})),
        (
            "failed",
            json!({"failure_detail":{"category":"execution"},"blob":"x".repeat(262144)}),
        ),
        ("queued", wait.clone()),
        ("succeeded", wait),
    ]
    .iter()
    .enumerate()
    {
        db.execute(
            "INSERT INTO tasks VALUES(?1,unixepoch(),unixepoch(),?2,?3)",
            rusqlite::params![n.to_string(), status, data.to_string()],
        )
        .unwrap();
    }
    let result = daily(&db).unwrap();
    assert_eq!(
        result["causes"],
        json!({"waiting":1,"provider":1,"unknown":2})
    );
    assert!(!result.to_string().contains("private"));
}

#[test]
fn period_usage_excludes_missing_measurements_and_keeps_timeouts() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE tasks(task_id TEXT PRIMARY KEY,created_at TEXT,updated_at TEXT,status TEXT,result_json TEXT);
        CREATE TABLE child_task_graph_nodes(parent_task_id TEXT);
        CREATE TABLE llm_cost_ledger(task_id TEXT,prompt_label TEXT,record_json TEXT);
        INSERT INTO tasks VALUES ('y',unixepoch()-172800,unixepoch()-172790,'timeout',NULL),
          ('old',unixepoch()-691200,unixepoch(),'succeeded',NULL);
        INSERT INTO llm_cost_ledger VALUES
        ('y','plan',json_object('usage',json_object('prompt_tokens',24,'cached_tokens',12))),
        ('y','verifier',json_object('usage',json_object('prompt_tokens',6,'cached_tokens',12))),
        ('y','other',json_object('usage',json_object('prompt_tokens','99','completion_tokens',0))),
        ('y','other','broken');").unwrap();
    assert_eq!(daily(&db).unwrap()["total"], 0);
    let r = task_summary(&db, true).unwrap();
    for (key, n) in [
        ("failed", 1),
        ("total", 1),
        ("input", 30),
        ("plan_input", 24),
        ("verifier_input", 6),
        ("cached_input", 12),
        ("cache_measured", 1),
        ("calls", 4),
        ("measured", 2),
        ("output_measured", 1),
    ] {
        assert_eq!(r[key], n, "{key}");
    }
    assert_eq!(r["causes"]["execution"], 1);
}
