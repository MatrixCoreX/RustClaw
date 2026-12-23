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
