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
