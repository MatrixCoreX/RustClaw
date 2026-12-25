use super::*;

#[test]
fn repeated_schema_setup_indexes_both_reads_and_handles_legacy_json() -> rusqlite::Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        r#"CREATE TABLE tasks(principal_id TEXT, kind TEXT, channel TEXT, payload_json TEXT,
             status TEXT, result_json TEXT, updated_at TEXT, created_at TEXT, task_id TEXT);
         INSERT INTO tasks VALUES
             ('owner','ask','ui','bad json','failed',NULL,'','2','a'),
             ('owner','ask','ui','{}','succeeded','{"transcription_delivery":true}', '3','2','b'),
             ('other','ask','ui','{}','succeeded','{"transcription_delivery":true}',NULL,'4','c');"#,
    )?;
    ensure_schema(&db)?;
    ensure_schema(&db)?;
    let candidates = transcript_candidate_filter();
    let visible: i64 = db.query_row(
        &format!("SELECT COUNT(*) FROM tasks WHERE principal_id='owner' AND {candidates}"),
        [],
        |row| row.get(0),
    )?;
    assert_eq!(visible, 1);
    let transcript_plan: String = db.query_row(
        &format!("EXPLAIN QUERY PLAN SELECT rowid FROM tasks WHERE principal_id='owner' AND {candidates}"),
        [], |row| row.get(3),
    )?;
    assert!(
        transcript_plan.contains("idx_tasks_transcript_history"),
        "{transcript_plan}"
    );
    let newest: i64 = db.query_row(
        &format!("SELECT rowid FROM tasks WHERE {TASK_UPDATED_AT} >= 1 ORDER BY {TASK_UPDATED_AT} DESC,rowid DESC LIMIT 1"),
        [], |row| row.get(0),
    )?;
    assert_eq!(newest, 3);
    Ok(())
}

#[test]
fn idle_cancel_scan_only_visits_pending_results_and_tracks_settlement() -> rusqlite::Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        r#"CREATE TABLE tasks(principal_id TEXT, kind TEXT, channel TEXT, payload_json TEXT,
              status TEXT, result_json TEXT, updated_at TEXT, created_at TEXT, task_id TEXT PRIMARY KEY);
           CREATE INDEX idx_tasks_status_created_at ON tasks(status, created_at);
           INSERT INTO tasks(status, result_json, updated_at, task_id) VALUES
             ('canceled','invalid','1','bad'),
             ('canceled',json_object('large',hex(zeroblob(400000))),'1','old'),
             ('canceled','{"task_lifecycle":{"state":"cancel_requested"}}','2','b'),
             ('canceled','{"task_lifecycle":{"state":"cancel_requested"}}','2','a'),
             ('succeeded','{"task_lifecycle":{"state":"cancel_requested"}}','1','unrelated');"#,
    )?;
    ensure_schema(&db)?;
    ensure_schema(&db)?;
    let sql = pending_cancellations();
    let plan = db
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?
        .query_map([64], |r| r.get::<_, String>(3))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert!(
        plan.iter().any(|s| s.contains("idx_tasks_cancel_pending")),
        "{plan:?}"
    );
    assert!(!plan.iter().any(|s| s.contains("TEMP B-TREE")));
    let pending = || {
        db.prepare(&sql)?
            .query_map([1], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()
    };
    assert_eq!(pending()?, ["a"]);
    db.execute("UPDATE tasks SET result_json='{}' WHERE task_id='a'", [])?;
    assert_eq!(pending()?, ["b"]);
    db.execute("UPDATE tasks SET status='failed' WHERE task_id='b'", [])?;
    assert!(pending()?.is_empty());
    Ok(())
}
