use rusqlite::{params, Connection};

use super::*;

fn setup_db() -> Connection {
    let db = Connection::open_in_memory().expect("fixture db");
    db.execute_batch(crate::INIT_SQL).expect("base schema");
    crate::db_init::ensure_schedule_schema(&db).expect("schedule schema");
    crate::db_init::ensure_memory_schema(&db).expect("memory schema");
    crate::db_init::ensure_channel_schema(&db).expect("channel schema");
    crate::repo::auth::ensure_key_auth_schema(&db).expect("auth schema");
    crate::memory::indexing::ensure_retrieval_schema(&db).expect("retrieval schema");
    crate::memory::jobs::ensure_memory_job_schema(&db).expect("jobs startup");
    initialize_storage_pressure(&db, &MemoryConfig::default(), 100)
        .expect("explicit configured storage startup");
    db
}

#[test]
fn row_quota_is_applied_per_principal_without_cross_principal_eviction() {
    let db = setup_db();
    super::super::scope::ensure_memory_scope_schema(&db).expect("scope schema");
    super::super::jobs::ensure_memory_job_schema(&db).expect("jobs schema");
    let now = 2_000_000_000_i64;
    for (principal, user_id, count) in [
        ("principal-heavy", 10_i64, 5_i64),
        ("principal-light", 20_i64, 2_i64),
    ] {
        for sequence in 0..count {
            db.execute(
                "INSERT INTO memories(
                    memory_id, user_id, chat_id, user_key, principal_id, scope_kind,
                    scope_ref, channel, role, content, created_at, created_at_ts
                 ) VALUES (?1, ?2, 1, ?3, ?3, 'principal', ?3, 'ui', 'user',
                           ?4, ?5, ?6)",
                params![
                    format!("memory-{principal}-{sequence}"),
                    user_id,
                    principal,
                    format!("content-{sequence}"),
                    now.to_string(),
                    now + sequence,
                ],
            )
            .expect("insert source row");
        }
    }
    let mut config = MemoryConfig::default();
    config.max_rows = 2;
    config.retention_days = 3650;
    config.storage_soft_limit_bytes = u64::MAX / 2;
    let report = cleanup_memory_data(&db, &config, now + 10).expect("cleanup");
    assert_eq!(report.deleted_source_rows, 3);
    for principal in ["principal-heavy", "principal-light"] {
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM memories WHERE principal_id = ?1",
                [principal],
                |row| row.get(0),
            )
            .expect("count principal rows");
        assert_eq!(count, 2, "{principal}");
    }
}

#[test]
fn pressure_state_machine_is_monotonic_by_threshold() {
    assert_eq!(pressure_state(74, 100), "normal");
    assert_eq!(pressure_state(75, 100), "derived_cleanup");
    assert_eq!(pressure_state(85, 100), "backfill_paused");
    assert_eq!(pressure_state(95, 100), "automatic_generation_paused");
    assert_eq!(pressure_state(100, 100), "explicit_write_blocked");
}

#[path = "retention_accounting_tests.rs"]
mod accounting;

#[path = "retention_duration_tests.rs"]
mod duration_bounds;

#[test]
fn evidence_retention_checks_exact_id_and_owner_using_the_primary_key() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE memories(id INTEGER PRIMARY KEY, principal_id TEXT);
         CREATE TABLE memory_evidence(principal_id TEXT,source_type TEXT,source_ref TEXT,availability TEXT,redacted_excerpt TEXT);
         INSERT INTO memories VALUES(31,'a');
         INSERT INTO memory_evidence VALUES
            ('a','memory','31','available','keep'),
            ('b','memory','31','available','wrong owner'),
            ('a','memory','031','available','padding'),
            ('a','memory','31x','available','suffix'),
            ('a','memory','32','available','missing'),
            ('a','other','32','available','other');"
    ).unwrap();
    let sql = include_str!("retire_missing_evidence.sql");
    let plan = db
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .unwrap()
        .query_map([], |r| r.get::<_, String>(3))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert!(
        plan.iter()
            .any(|s| s.contains("SEARCH m USING INTEGER PRIMARY KEY")),
        "{plan:?}"
    );
    assert_eq!(db.execute(sql, []).unwrap(), 4);
    assert_eq!(db.execute(sql, []).unwrap(), 0);
    assert_eq!(db.query_row("SELECT COUNT(*) FROM memory_evidence WHERE availability='source_unavailable' AND redacted_excerpt IS NULL",[],|r|r.get::<_,i64>(0)).unwrap(),4);
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM memory_evidence WHERE redacted_excerpt IN ('keep','other')",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
}

#[test]
fn retention_retires_owned_projections_across_batches_and_rolls_back_failures() {
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch(
       "CREATE TABLE memories(id INTEGER PRIMARY KEY, principal_id TEXT);
        CREATE TABLE memory_facts(id INTEGER PRIMARY KEY,principal_id TEXT,memory_id TEXT UNIQUE);
        CREATE TABLE user_preferences(principal_id TEXT,pref_key TEXT);
        CREATE TABLE memory_retrieval_index(id INTEGER PRIMARY KEY,principal_id TEXT,scope_kind TEXT,scope_ref TEXT,source_kind TEXT,source_ref TEXT,source_memory_id INTEGER);
        CREATE TABLE memory_embedding_jobs(retrieval_id INTEGER,principal_id TEXT,scope_kind TEXT,scope_ref TEXT,status TEXT,cancel_requested INTEGER,updated_at_ts INTEGER);
        CREATE TABLE memory_vector_rows(retrieval_id INTEGER,principal_id TEXT,scope_kind TEXT,scope_ref TEXT,status TEXT,updated_at_ts INTEGER);
        CREATE TABLE memory_retrieval_index_fts(id INTEGER PRIMARY KEY);
        INSERT INTO memory_facts VALUES(7,'a','opaque');
        INSERT INTO memory_retrieval_index VALUES
           (1,'a','principal','a','memory_fact','memory_fact:7',NULL),
           (2,'a','principal','a','memory_fact','7',NULL),
           (3,'a','principal','a','memory_fact','opaque',NULL),
           (4,'b','principal','b','memory_fact','opaque',NULL),
           (5,'a','principal','a','memory_fact','memory_fact:07',NULL);
        WITH RECURSIVE n(x) AS (VALUES(6) UNION ALL SELECT x+1 FROM n WHERE x<520)
        INSERT INTO memory_retrieval_index SELECT x,'a','principal','a','memory',NULL,x FROM n;
        INSERT INTO memory_retrieval_index_fts SELECT id FROM memory_retrieval_index;
        INSERT INTO memory_embedding_jobs VALUES (520,'a','principal','a','queued',0,0);
        INSERT INTO memory_vector_rows VALUES (520,'a','principal','a','active',0),(520,'b','principal','b','active',0);
        CREATE TRIGGER prevent_partial BEFORE DELETE ON memory_retrieval_index_fts
        WHEN OLD.id=520 BEGIN SELECT RAISE(ABORT,'fixture'); END;"
    ).unwrap();
    {
        let tx = db.transaction().unwrap();
        assert!(retire_missing_projections(&tx).is_err());
        tx.rollback().unwrap();
    }
    let count = |db: &Connection, sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM memory_retrieval_index"),
        520
    );
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM memory_retrieval_index_fts"),
        520
    );
    assert_eq!(
        count(
            &db,
            "SELECT SUM(cancel_requested) FROM memory_embedding_jobs"
        ),
        0
    );
    db.execute_batch("DROP TRIGGER prevent_partial").unwrap();
    let tx = db.transaction().unwrap();
    assert_eq!(retire_missing_projections(&tx).unwrap(), 517);
    assert_eq!(retire_missing_projections(&tx).unwrap(), 0);
    tx.commit().unwrap();
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM memory_retrieval_index WHERE id IN (1,2,3)"
        ),
        3
    );
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM memory_retrieval_index_fts"),
        3
    );
    assert_eq!(
        count(
            &db,
            "SELECT SUM(cancel_requested) FROM memory_embedding_jobs"
        ),
        1
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM memory_vector_rows WHERE status='tombstone' AND principal_id='a'"
        ),
        1
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM memory_vector_rows WHERE status='active' AND principal_id='b'"
        ),
        1
    );
}
