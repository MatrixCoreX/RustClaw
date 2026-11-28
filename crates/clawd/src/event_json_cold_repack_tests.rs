use super::*;

#[test]
fn repacking_preserves_content_and_commits_the_cursor() -> anyhow::Result<()> {
    let mut db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE task_event_chunks (chunk_id BLOB PRIMARY KEY, payload_json TEXT NOT NULL,
                                         storage_version INTEGER NOT NULL, storage_blob BLOB);",
    )?;
    ensure_schema(&db)?;
    let raw = serde_json::to_string(&vec!["older event contents".repeat(105); 5])?;
    let digest = Sha256::digest(raw.as_bytes()).to_vec();
    db.execute(
        "INSERT INTO task_event_chunks VALUES (?1,?2,1,NULL)",
        params![digest, raw],
    )?;
    let first = batch(&mut db)?;
    assert_eq!(first.rows, 1);
    assert!(first.saved_bytes > 0);
    let (json, version, blob): (String, i64, Option<Vec<u8>>) = db.query_row(
        "SELECT payload_json,storage_version,storage_blob FROM task_event_chunks WHERE chunk_id=?1",
        [digest],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    assert_eq!(
        event_json_storage::decode(&json, version, blob.as_deref())?,
        raw
    );
    assert_eq!(batch(&mut db)?.rows, 0);
    Ok(())
}
