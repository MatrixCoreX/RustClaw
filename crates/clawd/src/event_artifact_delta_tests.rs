use super::*;
#[test]
fn artifact_delta_roundtrip_isolation_corruption_and_rollback() {
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE task_event_chunk_state(key TEXT PRIMARY KEY);CREATE TABLE task_event_artifacts(task_id TEXT,artifact_id TEXT,payload_json TEXT,storage_version INTEGER,storage_blob BLOB,payload_bytes INTEGER,PRIMARY KEY(task_id,artifact_id))").unwrap();
    let data = (0..20000)
        .map(|i| format!("entry-{i}:{};", i * 17))
        .collect::<String>();
    let mut ids = vec![];
    for prefix in ["abc", "changed", "third"] {
        let raw = serde_json::json!({"log":format!("{prefix}{data}")}).to_string();
        let id = format!("{PREFIX}{:x}", Sha256::digest(raw.as_bytes()));
        let full = storage::encode(&raw, false).unwrap();
        assert_eq!(full.version, 2);
        db.execute(
            "INSERT INTO task_event_artifacts VALUES ('task',?1,?2,?3,?4,?5)",
            params![id, full.json, full.version, full.blob, raw.len() as i64],
        )
        .unwrap();
        ids.push((id, raw));
    }
    let (n, saved) = migrate(&mut db, true).unwrap();
    eprintln!("artifact delta rows={n} saved_bytes={saved}");
    assert_eq!(n, 2);
    assert!(saved > 0);
    assert_eq!(migrate(&mut db, true).unwrap().0, 0);
    let mut b: Vec<u8> = db
        .query_row(
            "SELECT storage_blob FROM task_event_artifacts WHERE artifact_id=?1",
            [&ids[1].0],
            |r| r.get(0),
        )
        .unwrap();
    let read = |task: &str, b: &[u8]| decode(&db, task, &ids[1].0, "{}", VERSION, Some(b));
    assert_eq!(read("task", &b).unwrap(), ids[1].1);
    assert!(read("foreign", &b).is_err());
    b.push(0);
    assert!(read("task", &b).is_err());
    b.pop();
    b[36..40].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(read("task", &b).is_err());
    assert_eq!(migrate(&mut db, false).unwrap().0, 2);
    for (id, raw) in ids {
        let blob:Vec<u8>=db.query_row("SELECT storage_blob FROM task_event_artifacts WHERE artifact_id=?1 AND storage_version=2",[id],|r|r.get(0)).unwrap();
        assert_eq!(storage::decode("{}", 2, Some(&blob)).unwrap(), raw);
    }
}
