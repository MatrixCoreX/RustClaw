use rusqlite::Connection;

use super::*;

pub(super) fn setup_db() -> Connection {
    let db = Connection::open_in_memory().expect("fixture db");
    db.execute_batch(crate::INIT_SQL).expect("base schema");
    crate::db_init::ensure_schedule_schema(&db).expect("schedule schema");
    crate::db_init::ensure_memory_schema(&db).expect("memory schema");
    crate::db_init::ensure_channel_schema(&db).expect("channel schema");
    crate::repo::auth::ensure_key_auth_schema(&db).expect("auth schema");
    crate::memory::indexing::ensure_retrieval_schema(&db).expect("retrieval schema");
    db
}

pub(super) fn fixture_task(task_id: &str) -> crate::ClaimedTask {
    crate::ClaimedTask {
        claim_attempt: 1,
        task_id: task_id.to_string(),
        user_id: 1,
        chat_id: 2,
        user_key: Some("fixture-key".to_string()),
        channel: "ui".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: "{}".to_string(),
    }
}

fn fixture_settings() -> super::super::settings::MemoryEffectiveSettings {
    use super::super::settings::{
        ExternalContextPolicy, MemoryEffectiveSettings, MemoryRequestedSettings, MemorySettingMode,
        MemorySettingScope,
    };
    MemoryEffectiveSettings {
        schema_version: 1,
        scope: MemorySettingScope::Principal,
        target_principal_id: "principal-fixture".to_string(),
        conversation_id: None,
        requested: MemoryRequestedSettings {
            use_mode: MemorySettingMode::Enabled,
            generate_mode: MemorySettingMode::Enabled,
            external_context_policy: ExternalContextPolicy::Exclude,
        },
        use_memory: true,
        generate_memory: true,
        external_context_policy: ExternalContextPolicy::Exclude,
        use_source: "fixture".to_string(),
        generate_source: "fixture".to_string(),
        external_context_source: "fixture".to_string(),
        managed_deny_reason: None,
        revision: 1,
        policy_digest: "policy-fixture".to_string(),
        restart_required: false,
    }
}

#[test]
fn durable_job_schema_is_idempotent_and_has_required_constraints() {
    let db = setup_db();
    ensure_memory_job_schema(&db).expect("first migration");
    ensure_memory_job_schema(&db).expect("idempotent migration");

    for table in [
        "memory_source_events",
        "memory_jobs",
        "memory_raw_candidates",
        "memory_evidence",
        "memory_retention_ledger",
        "memory_storage_pressure",
        "memory_principal_quotas",
    ] {
        assert!(table_exists(&db, table).expect("inspect table"), "{table}");
    }
    let pressure: (String, i64) = db
        .query_row(
            "SELECT state, revision FROM memory_storage_pressure WHERE singleton_id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("pressure seed");
    assert_eq!(pressure, ("normal".to_string(), 1));
}

#[test]
fn outbox_reconciliation_uses_the_canonical_task_schema_and_terminal_status() {
    let db = setup_db();
    ensure_memory_job_schema(&db).expect("job schema");
    db.execute(
        "INSERT INTO tasks(
            task_id, user_id, chat_id, user_key, principal_id, channel, kind,
            payload_json, status, created_at, updated_at
         ) VALUES (
            'task-reconcile', 1, 2, 'fixture-key', 'principal-fixture', 'ui', 'ask',
            '{}', 'succeeded', '100', '100'
         )",
        [],
    )
    .expect("canonical task");
    db.execute(
        "INSERT INTO memories(
            memory_id, user_id, chat_id, user_key, principal_id, scope_kind, scope_ref,
            channel, role, content, created_at, created_at_ts
         ) VALUES (
            'memory-reconcile', 1, 2, 'fixture-key', 'principal-fixture', 'principal',
            'principal-fixture', 'ui', 'assistant', 'fixture', '100', 100
         )",
        [],
    )
    .expect("matching memory");

    assert_eq!(
        missing_turn_task_ids(&db).expect("canonical reconciliation query"),
        vec!["task-reconcile"]
    );
    db.execute("INSERT INTO memory_turn_evidence_deferrals VALUES ('task-reconcile','principal-fixture',2,100,'memory_job_source_binding_unverified')", []).unwrap();
    assert!(missing_turn_task_ids(&db).unwrap().is_empty());
    assert_eq!(
        db.query_row(
            "SELECT reason_code FROM memory_turn_evidence_deferrals",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "memory_pair_missing_user"
    );
    db.execute(
        "UPDATE memories SET content='new evidence' WHERE memory_id='memory-reconcile'",
        [],
    )
    .unwrap();
    assert_eq!(missing_turn_task_ids(&db).unwrap(), vec!["task-reconcile"]);
    // Coincident memory from an ordinary turn must not re-open child work.
    for payload in [
        r#"{"memory_mode":"isolated"}"#,
        r#"{"task_role":"subagent_child"}"#,
        r#"{"task_role":"subagent_child","memory_mode":"read_only"}"#,
    ] {
        db.execute("UPDATE tasks SET payload_json=?1", [payload])
            .unwrap();
        db.execute("INSERT INTO memory_turn_evidence_deferrals VALUES ('task-reconcile','principal-fixture',2,100,'memory_pair_not_unique_or_mismatch')", []).unwrap();
        assert!(missing_turn_task_ids(&db).unwrap().is_empty());
        assert_eq!(
            db.query_row(
                "SELECT COUNT(*) FROM memory_turn_evidence_deferrals",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }
    db.execute("UPDATE tasks SET payload_json='{}'", [])
        .unwrap();
    db.execute(
        "UPDATE tasks SET status = 'failed' WHERE task_id = 'task-reconcile'",
        [],
    )
    .expect("change terminal status");
    assert!(missing_turn_task_ids(&db)
        .expect("failed task query")
        .is_empty());
}

#[test]
fn cancellation_is_principal_and_scope_bounded() {
    let db = setup_db();
    ensure_memory_job_schema(&db).expect("job schema");
    for (job_id, principal_id, scope_ref) in [
        ("job-a", "principal-a", "conversation-a"),
        ("job-b", "principal-a", "conversation-b"),
        ("job-c", "principal-b", "conversation-a"),
    ] {
        db.execute(
            "INSERT INTO memory_jobs(
                job_id, job_kind, principal_id, scope_kind, scope_ref, source_digest,
                eligibility_json, settings_revision, policy_digest, provider_name,
                provider_type, model_name, model_capability_digest, status,
                not_before_ts, created_at_ts, updated_at_ts
             ) VALUES (?1, 'extract', ?2, 'conversation', ?3, 'digest', '{}', 1,
                       'policy', 'provider', 'provider_type', 'model', 'capability',
                       'queued', 0, 0, 0)",
            rusqlite::params![job_id, principal_id, scope_ref],
        )
        .expect("insert fixture job");
    }

    assert_eq!(
        request_cancel_for_scope(&db, "principal-a", Some("conversation-a")).expect("cancel scope"),
        1
    );
    let cancelled = db
        .prepare("SELECT job_id FROM memory_jobs WHERE cancel_requested = 1 ORDER BY job_id")
        .expect("prepare")
        .query_map([], |row| row.get::<_, String>(0))
        .expect("query")
        .collect::<Result<Vec<_>, _>>()
        .expect("collect");
    assert_eq!(cancelled, vec!["job-a"]);
}

#[test]
fn source_events_and_outbox_jobs_share_the_callers_transaction() {
    let mut db = setup_db();
    ensure_memory_job_schema(&db).expect("job schema");
    let state = crate::AppState::test_default_with_fixture_provider();
    let task = fixture_task("task-atomic");
    let settings = fixture_settings();
    let eligibility =
        super::super::eligibility::build_turn_eligibility(&task, &serde_json::json!({}), &settings);
    let transaction = db.transaction().expect("transaction");
    for (id, role) in [(1_i64, "user"), (2_i64, "assistant")] {
        transaction
            .execute(
                "INSERT INTO memories(
                    id, memory_id, user_id, chat_id, user_key, principal_id, scope_kind,
                    scope_ref, channel, role, content, created_at, created_at_ts
                 ) VALUES (?1, ?2, 1, 2, 'fixture-key', 'principal-fixture', 'principal',
                           'principal-fixture', 'ui', ?3, ?4, '1', 1)",
                rusqlite::params![id, format!("memory-{id}"), role, format!("content-{id}")],
            )
            .expect("source row");
    }
    let jobs = enqueue_prepared_turn_jobs(
        &state,
        &task,
        &settings,
        &eligibility,
        "principal",
        "principal-fixture",
        Some(1),
        Some(2),
        true,
        &transaction,
    )
    .expect("enqueue in transaction");
    assert!(!jobs.is_empty());
    transaction.rollback().expect("rollback");
    for table in ["memories", "memory_source_events", "memory_jobs"] {
        let count: i64 = db
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .expect("count after rollback");
        assert_eq!(count, 0, "{table}");
    }
}

#[test]
fn claims_are_single_owner_recover_expired_leases_and_favor_unserved_principals() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let db = state.core.db.get().expect("state fixture db");
    db.execute_batch(crate::INIT_SQL).expect("base schema");
    crate::db_init::ensure_schedule_schema(&db).expect("schedule schema");
    crate::db_init::ensure_memory_schema(&db).expect("memory schema");
    crate::db_init::ensure_channel_schema(&db).expect("channel schema");
    crate::repo::auth::ensure_key_auth_schema(&db).expect("auth schema");
    crate::memory::indexing::ensure_retrieval_schema(&db).expect("retrieval schema");
    ensure_memory_job_schema(&db).expect("job schema");
    let now = crate::now_ts_u64() as i64;
    for (job_id, principal, created_at) in [
        ("job-a1", "principal-a", now - 3),
        ("job-a2", "principal-a", now - 2),
        ("job-b1", "principal-b", now - 1),
    ] {
        // Match production enqueue prerequisites; preserve every claim,
        // fairness, and recovery assertion below.
        crate::memory::retention::ensure_principal_quota(&db, &state.policy.memory, principal, now)
            .expect("initialize principal quota before queued work");
        db.execute(
            "INSERT INTO memory_jobs(
                job_id, job_kind, principal_id, scope_kind, scope_ref, source_digest,
                eligibility_json, settings_revision, policy_digest, provider_name,
                provider_type, model_name, model_capability_digest, status,
                not_before_ts, created_at_ts, updated_at_ts
             ) VALUES (?1, 'extract', ?2, 'principal', ?2, 'digest', '{}', 1,
                       'policy', 'provider', 'type', 'model', 'capability', 'queued',
                       ?3, ?4, ?4)",
            rusqlite::params![job_id, principal, now - 10, created_at],
        )
        .expect("insert job");
    }
    drop(db);
    let first = claim_next_job(&state, "worker-a")
        .expect("first claim")
        .expect("first job");
    assert_eq!(first.job_id, "job-a1");
    let second = claim_next_job(&state, "worker-b")
        .expect("second claim")
        .expect("second job");
    assert_eq!(second.job_id, "job-b1");
    let db = state.core.db.get().expect("state db");
    db.execute(
        "UPDATE memory_jobs SET lease_expires_at_ts = ?1 WHERE job_id = 'job-a1'",
        [now - 1],
    )
    .expect("expire lease");
    drop(db);
    let remaining = claim_next_job(&state, "worker-c")
        .expect("remaining claim")
        .expect("remaining job");
    assert_eq!(remaining.job_id, "job-a2");
    let recovered = claim_next_job(&state, "worker-d")
        .expect("recovery claim")
        .expect("recovered job");
    assert_eq!(recovered.job_id, "job-a1");
    assert_eq!(recovered.attempt, 2);
}

#[test]
fn idle_claim_remains_read_only_while_another_connection_holds_the_writer_lock() {
    let db_path = std::env::temp_dir().join(format!(
        "agent-runtime-memory-idle-{}.sqlite",
        uuid::Uuid::new_v4().simple()
    ));
    let manager = r2d2_sqlite::SqliteConnectionManager::file(&db_path).with_init(
        |connection: &mut rusqlite::Connection| {
            connection.busy_timeout(std::time::Duration::from_millis(50))?;
            connection.pragma_update(None, "journal_mode", "WAL")?;
            connection.pragma_update(None, "synchronous", "NORMAL")?;
            connection.pragma_update(None, "foreign_keys", "ON")?;
            Ok(())
        },
    );
    let pool = r2d2::Pool::builder()
        .max_size(2)
        .build(manager)
        .expect("build file-backed memory test pool");
    let mut state = crate::AppState::test_default_with_fixture_provider();
    state.core.db = pool;
    let state = state.with_seeded_db_schema();
    {
        let db = state.core.db.get().expect("memory setup connection");
        ensure_memory_job_schema(&db).expect("initialize memory jobs");
    }
    {
        let first = state.core.db.get().expect("prime first pool connection");
        let second = state.core.db.get().expect("prime second pool connection");
        drop((first, second));
    }

    let writer = rusqlite::Connection::open(&db_path).expect("open competing writer");
    writer
        .busy_timeout(std::time::Duration::from_millis(50))
        .unwrap();
    writer
        .execute_batch("BEGIN IMMEDIATE")
        .expect("hold sqlite writer lock");
    let claimed = claim_next_job(&state, "idle-read-only-worker")
        .expect("idle claim must not need the writer lock");
    assert!(claimed.is_none());
    writer.execute_batch("ROLLBACK").unwrap();
    drop(writer);
    drop(state);

    for path in [
        db_path.clone(),
        db_path.with_extension("sqlite-wal"),
        db_path.with_extension("sqlite-shm"),
    ] {
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn active_worker_heartbeat_renews_lease_and_respects_cancellation_fence() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let db = state.core.db.get().expect("state fixture db");
    db.execute_batch(crate::INIT_SQL).expect("base schema");
    crate::db_init::ensure_schedule_schema(&db).expect("schedule schema");
    crate::db_init::ensure_memory_schema(&db).expect("memory schema");
    crate::db_init::ensure_channel_schema(&db).expect("channel schema");
    crate::repo::auth::ensure_key_auth_schema(&db).expect("auth schema");
    crate::memory::indexing::ensure_retrieval_schema(&db).expect("retrieval schema");
    ensure_memory_job_schema(&db).expect("job schema");
    let now = crate::now_ts_u64() as i64;
    db.execute(
        "INSERT INTO memory_jobs(
            job_id, job_kind, principal_id, scope_kind, scope_ref, source_digest,
            eligibility_json, settings_revision, policy_digest, provider_name,
            provider_type, model_name, model_capability_digest, status, lease_owner,
            lease_expires_at_ts, not_before_ts, created_at_ts, updated_at_ts
         ) VALUES ('heartbeat-job', 'extract', 'principal-a', 'principal',
                   'principal-a', 'digest', '{}', 1, 'policy', 'provider', 'type',
                   'model', 'capability', 'running', 'worker-a', ?1, ?1, ?1, ?1)",
        [now + 1],
    )
    .expect("running job");
    drop(db);

    renew_job_lease(&state, "heartbeat-job", "worker-a").expect("renew lease");
    let db = state.core.db.get().unwrap();
    let renewed: i64 = db
        .query_row(
            "SELECT lease_expires_at_ts FROM memory_jobs WHERE job_id = 'heartbeat-job'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(renewed >= now + state.policy.memory.background_lease_seconds as i64);
    db.execute(
        "UPDATE memory_jobs SET cancel_requested = 1 WHERE job_id = 'heartbeat-job'",
        [],
    )
    .unwrap();
    drop(db);
    assert!(renew_job_lease(&state, "heartbeat-job", "worker-a").is_err());
}

fn operations_state() -> crate::AppState {
    let state = crate::AppState::test_default_with_fixture_provider().with_seeded_db_schema();
    let db = state.core.db.get().unwrap();
    ensure_memory_job_schema(&db).unwrap();
    drop(db);
    state
}

fn insert_operations_job(state: &crate::AppState, status: &str) {
    let db = state.core.db.get().unwrap();
    db.execute("INSERT INTO tasks(task_id,user_id,chat_id,user_key,principal_id,channel,kind,payload_json,status,created_at,updated_at)
        VALUES ('operations-source',1,2,'fixture-key','principal-fixture','ui','ask','{}','succeeded','1','1')", []).unwrap();
    db.execute("INSERT INTO memory_jobs(job_id,job_kind,principal_id,scope_kind,scope_ref,source_task_id,source_digest,
        eligibility_json,settings_revision,policy_digest,provider_name,provider_type,model_name,model_capability_digest,
        status,lease_owner,not_before_ts,created_at_ts,updated_at_ts)
        VALUES ('operations-job','extract','principal-fixture','principal','principal-fixture','operations-source','digest',
        '{}',1,'policy','unavailable','unavailable','unavailable','digest',?1,'worker-a',0,0,0)", [status]).unwrap();
}

#[test]
fn reconciliation_preserves_source_selection_instead_of_stamping_empty_binding() {
    let state = operations_state();
    insert_operations_job(&state, "failed");
    let db = state.core.db.get().unwrap();
    let mut job = load_job(&db, "operations-job").unwrap().unwrap();
    drop(db);
    job.provider_type.clear();
    job.model_name.clear();
    let task = load_source_task(&state, &job).unwrap();
    assert!(serde_json::from_str::<Value>(&task.payload_json)
        .unwrap()
        .get("_agent_model_selection")
        .is_none());
    assert!(!state.task_llm_providers(&task).is_empty());
    job.provider_type = "unavailable".into();
    job.model_name = "unavailable".into();
    let pinned = load_source_task(&state, &job).unwrap();
    assert!(
        state.task_llm_providers(&pinned).is_empty(),
        "an execution binding may never silently switch models"
    );
}

#[test]
fn durable_failure_records_classification_and_retries_only_transient_failures() {
    let state = operations_state();
    insert_operations_job(&state, "running");
    let failure = JobFailure::new("memory_job_provider_unavailable", false, "preflight");
    fail_or_retry_job(&state, "operations-job", "worker-a", 1, &failure).unwrap();
    let db = state.core.db.get().unwrap();
    let job = load_job(&db, "operations-job").unwrap().unwrap();
    assert_eq!(job.status, "failed");
    assert!(!job.retryable);
    let checkpoint: Value = serde_json::from_str(&job.checkpoint_json).unwrap();
    assert_eq!(checkpoint["failure"]["phase"], "preflight");
    db.execute("UPDATE memory_jobs SET status='running',lease_owner='worker-b' WHERE job_id='operations-job'", []).unwrap();
    drop(db);
    assert!(
        fail_or_retry_job(&state, "operations-job", "worker-a", 1, &failure).is_err(),
        "stale worker cannot finish another lease"
    );
    let transient = JobFailure::new("memory_job_provider_timeout", true, "extract_provider");
    fail_or_retry_job(&state, "operations-job", "worker-b", 1, &transient).unwrap();
    let db = state.core.db.get().unwrap();
    let job = load_job(&db, "operations-job").unwrap().unwrap();
    assert_eq!(job.status, "retry_wait");
    assert!(job.retryable);
}

#[test]
fn missing_provider_is_rejected_before_a_durable_job_is_created() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let mut task = fixture_task("unconfigured");
    task.payload_json = json!({"_agent_model_selection": {"schema_version":1,"provider":"unavailable","model":"unavailable","authority":"server_validated_model_catalog"}}).to_string();
    let error =
        provider_snapshot_for_job(&state, &task, &fixture_settings(), "extract").unwrap_err();
    assert_eq!(
        JobFailure::from_error(&error).error_code,
        "memory_job_provider_unavailable"
    );
}

#[test]
fn legacy_retry_cannot_touch_another_principal_or_a_progressed_job() {
    let state = operations_state();
    insert_operations_job(&state, "failed");
    let db = state.core.db.get().unwrap();
    db.execute(
        "UPDATE memory_jobs SET progress_current=1 WHERE job_id='operations-job'",
        [],
    )
    .unwrap();
    drop(db);
    assert_eq!(
        recovery::retry_unavailable(&state, "principal-fixture").unwrap()["requeued_jobs"],
        0
    );
    assert_eq!(
        recovery::retry_unavailable(&state, "another-principal").unwrap()["requeued_jobs"],
        0
    );
    let jobs = recovery::list(&state, "principal-fixture").unwrap();
    assert_eq!(jobs[0].status, "failed");
    assert!(recovery::list(&state, "another-principal")
        .unwrap()
        .is_empty());
}

struct VendorModelFixture(std::path::PathBuf);
impl Drop for VendorModelFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn vendor_model_state() -> (crate::AppState, VendorModelFixture) {
    let root = std::env::temp_dir().join(format!(
        "agent-runtime-memory-model-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("config.toml");
    std::fs::write(&path, "[server]\nrequest_timeout_seconds=30\n[database]\nsqlite_path='fixture.db'\nbusy_timeout_ms=1000\nskill_data_root='skills'\n[worker]\nconcurrency=1\n[llm]\nselected_vendor='minimax'\nselected_model='fixture-memory-model'\n[llm.minimax]\nbase_url='http://127.0.0.1:1/v1'\napi_key='fixture-not-real'\nmodel='fixture-memory-model'\n").unwrap();
    let config = claw_core::config::AppConfig::load(path.to_str().unwrap()).unwrap();
    let mut state = operations_state();
    state.reload_ctx.config_path_for_reload = path.to_string_lossy().into_owned();
    state.core.llm_providers = crate::llm_gateway::build_providers_for_selection(
        &config,
        Some("minimax"),
        Some("fixture-memory-model"),
    );
    assert_eq!(state.core.llm_providers.len(), 1);
    assert_eq!(
        state.core.llm_providers[0].config.provider_type,
        "openai_compat"
    );
    (state, VendorModelFixture(root))
}

#[test]
fn verified_legacy_jobs_requeue_once_with_consent_and_an_audited_model_binding() {
    use super::super::settings::{update_memory_settings, MemorySettingsUpdateRequest};
    use claw_core::types::AuthIdentity;
    let (state, _vendor_fixture) = vendor_model_state();
    state.seed_test_auth_identity("fixture-key", "user");
    let db = state.core.db.get().unwrap();
    let principal = crate::repo::auth::principal_id_for_user_key(&db, "fixture-key")
        .unwrap()
        .unwrap();
    let actor = AuthIdentity {
        user_key: "fixture-key".into(),
        principal_id: principal.clone(),
        role: "user".into(),
        user_id: 1,
        chat_id: 2,
    };
    let request: MemorySettingsUpdateRequest = serde_json::from_value(json!({
        "scope":"principal", "generate_mode":"enabled", "use_mode":"enabled", "expected_revision":0
    }))
    .unwrap();
    let settings =
        update_memory_settings(&db, &actor, &request, state.policy.memory.long_term_enabled)
            .unwrap();
    assert!(settings.generate_memory);
    let mut task = fixture_task("verified-repair-source");
    task.payload_json = json!({"text":"authentic user input for durable recovery"}).to_string();
    db.execute("INSERT INTO tasks(task_id,user_id,chat_id,user_key,principal_id,channel,kind,payload_json,result_json,status,created_at,updated_at)
        VALUES (?1,1,2,'fixture-key',?2,'ui','ask',?3,?4,'succeeded','100','100')",
        params![task.task_id, principal, task.payload_json, json!({"text":"authentic answer"}).to_string()]).unwrap();
    for (id, role, content) in [
        (1, "user", "authentic user input for durable recovery"),
        (2, "assistant", "authentic answer"),
    ] {
        db.execute("INSERT INTO memories(id,user_id,chat_id,user_key,principal_id,channel,role,content,created_at,created_at_ts)
            VALUES (?1,1,2,'fixture-key',?2,'ui',?3,?4,'100',100)", params![id,principal,role,content]).unwrap();
    }
    // Production jobs pin the effective task/conversation view, not the settings editor view.
    drop(db);
    let settings = super::super::settings::resolve_task_memory_settings(&state, &task)
        .unwrap()
        .unwrap();
    let db = state.core.db.get().unwrap();
    let payload = serde_json::from_str(&task.payload_json).unwrap();
    let eligibility = super::super::eligibility::build_turn_eligibility(&task, &payload, &settings);
    let tx = db.unchecked_transaction().unwrap();
    let ids = enqueue_prepared_turn_jobs(
        &state,
        &task,
        &settings,
        &eligibility,
        "principal",
        &principal,
        Some(1),
        Some(2),
        true,
        &tx,
    )
    .unwrap();
    tx.commit().unwrap();
    assert!(!ids.is_empty());
    db.execute("UPDATE memory_jobs SET status='failed',provider_name='unavailable',provider_type='unavailable',
        model_name='unavailable',attempt=5,error_code='memory_job_execution_failed',retryable=0", []).unwrap();
    drop(db);
    let report = recovery::retry_unavailable(&state, &principal).unwrap();
    assert_eq!(
        report["requeued_jobs"],
        ids.len(),
        "repair report={report}; failures={:?}",
        recovery::list(&state, &principal)
            .unwrap()
            .iter()
            .map(|job| (&job.error_code, &job.checkpoint_json))
            .collect::<Vec<_>>()
    );
    assert_eq!(report["blocked_jobs"], 0);
    assert_eq!(
        recovery::retry_unavailable(&state, &principal).unwrap()["requeued_jobs"],
        0
    );
    // Replay the deployed protocol/vendor bug: no source/model side effect occurred.
    let db = state.core.db.get().unwrap();
    db.execute("UPDATE memory_jobs SET status='failed',error_code='memory_job_provider_unavailable',attempt=1", []).unwrap();
    drop(db);
    assert_eq!(
        recovery::retry_unavailable(&state, &principal).unwrap()["requeued_jobs"],
        ids.len()
    );
    for job in recovery::list(&state, &principal).unwrap() {
        assert_eq!(job.status, "queued");
        assert_eq!(job.attempt, 0);
        assert_ne!(job.provider_type, "unavailable");
        let task = load_source_task(&state, &job).unwrap();
        let payload: Value = serde_json::from_str(&task.payload_json).unwrap();
        assert_eq!(payload["_agent_model_selection"]["provider"], "minimax");
        validate_pinned_model(&state, &task, &job).unwrap();
        let checkpoint: Value = serde_json::from_str(&job.checkpoint_json).unwrap();
        assert_eq!(checkpoint["legacy_repair"]["previous_attempts"], 5);
        assert_eq!(
            checkpoint["model_binding_repair"]["reason_code"],
            "provider_protocol_binding_corrected"
        );
        assert_eq!(checkpoint["model_binding_repair"]["previous_attempts"], 1);
    }
}

#[test]
fn pinned_vendor_identity_does_not_select_a_transport_protocol() {
    let (state, _vendor_fixture) = vendor_model_state();
    insert_operations_job(&state, "failed");
    let db = state.core.db.get().unwrap();
    let mut job = load_job(&db, "operations-job").unwrap().unwrap();
    drop(db);
    let snapshot = provider_snapshot(Some(state.core.llm_providers[0].clone()));
    job.provider_name = snapshot.0;
    job.provider_type = snapshot.1;
    job.model_name = snapshot.2;
    job.model_capability_digest = snapshot.3;
    let task = load_source_task(&state, &job).unwrap();
    validate_pinned_model(&state, &task, &job).unwrap();
    let payload: Value = serde_json::from_str(&task.payload_json).unwrap();
    assert_eq!(payload["_agent_model_selection"]["provider"], "minimax");
    assert_ne!(
        payload["_agent_model_selection"]["provider"],
        job.provider_type
    );
}

#[test]
fn archived_legacy_jobs_are_never_implicitly_retried() {
    let state = operations_state();
    insert_operations_job(&state, "failed");
    let db = state.core.db.get().unwrap();
    db.execute("UPDATE memory_jobs SET checkpoint_json='{\"disposition\":{\"archived\":true}}' WHERE job_id='operations-job'", []).unwrap();
    drop(db);
    assert_eq!(recovery::retry_unavailable(&state,"principal-fixture").unwrap()["requeued_jobs"],0);
    let db = state.core.db.get().unwrap();
    assert_eq!(load_job(&db,"operations-job").unwrap().unwrap().status,"failed");
}

#[test]
fn isolated_turn_neither_records_sources_nor_enqueues_memory_work() {
    let state = operations_state();
    let mut task = fixture_task("isolated");
    task.payload_json = r#"{"memory_mode":"isolated"}"#.to_string();
    let db = state.core.db.get().unwrap();
    let count = || db.query_row("SELECT COUNT(*) FROM memories", [], |r| r.get::<_, i64>(0)).unwrap();
    let before = count();
    assert!(persist_turn_and_enqueue_in_connection(
        &state, &db, &task, "sample", Some("answer"), true, None
    ).unwrap().is_empty());
    assert_eq!(count(), before);
}

#[test]
fn delegated_turns_never_enter_user_memory_even_after_resume() {
    use crate::memory::settings::{can_record_turn, isolated, ChildMemoryPolicy};
    let state = operations_state();
    let db = state.core.db.get().unwrap();
    crate::memory::indexing::ensure_retrieval_schema(&db).unwrap();
    crate::memory::vector_store::ensure_vector_pipeline_schema(&db).unwrap();
    let counts = || {
        db.query_row(
            "SELECT (SELECT count(*) FROM memories), (SELECT count(*) FROM memory_jobs),
                    (SELECT count(*) FROM memory_source_events), (SELECT count(*) FROM memory_retrieval_index),
                    (SELECT count(*) FROM memory_vector_rows)", [],
            |r| Ok((r.get::<_,i64>(0)?, r.get::<_,i64>(1)?, r.get::<_,i64>(2)?,
                    r.get::<_,i64>(3)?, r.get::<_,i64>(4)?))
        ).unwrap()
    };
    let before = counts();
    let mut task = fixture_task("delegated-turn");
    assert!(can_record_turn(&task));
    for (parent, expected) in [
        (r#"{"memory_mode":"isolated"}"#, "isolated"),
        (r#"{"task_role":"subagent_child"}"#, "isolated"),
        (r#"{"conversation_id":"conversation-1"}"#, "read_only"),
    ] {
        let mut raw = parent.to_owned();
        for _ in 0..2 {
            let mut child = serde_json::json!({"task_role":"subagent_child", "text":"internal objective",
                "child_execution":{}, "child_task_contract":{"memory_mode":"read_only"}});
            ChildMemoryPolicy::from_parent(&raw)
                .unwrap()
                .apply(&mut child);
            assert_eq!(child["memory_mode"], expected);
            assert!(child.get("conversation_id").is_none());
            if expected == "read_only" {
                assert_eq!(
                    child["child_execution"]["memory_conversation_id"],
                    "conversation-1"
                );
            }
            raw = child.to_string();
            task.payload_json = raw.clone();
            assert_eq!(isolated(&task), expected == "isolated");
            assert!(!can_record_turn(&task));
            assert!(persist_turn_and_enqueue_in_connection(
                &state,
                &db,
                &task,
                "internal objective",
                Some("internal result"),
                true,
                Some(&fixture_settings())
            )
            .unwrap()
            .is_empty());
            assert!(crate::memory::resumed_turn::prepare(
                &state,
                &task,
                "succeeded",
                &serde_json::json!({"text":"internal result"}),
                true
            )
            .unwrap()
            .is_none());
            assert_eq!(counts(), before);
        }
    }
}

#[test]
fn turn_recovery_probes_source_and_time_indexes_without_duplicate_candidates() {
    let db = setup_db();
    ensure_memory_job_schema(&db).unwrap();
    db.execute_batch(
        "INSERT INTO tasks(task_id,user_id,chat_id,user_key,principal_id,channel,kind,
                           payload_json,status,created_at,updated_at)
         VALUES ('a',1,2,'key','p','ui','ask','{}','succeeded','100','100'),
                ('b',1,2,'key','p','ui','ask','{}','succeeded','100','100'),
                ('wrong-chat',1,3,'key','p','ui','ask','{}','succeeded','100','100'),
                ('wrong-owner',1,2,'key','q','ui','ask','{}','succeeded','100','100'),
                ('late',1,2,'key','p','ui','ask','{}','succeeded','111','111');
         INSERT INTO memories(memory_id,user_id,chat_id,user_key,principal_id,scope_kind,
                              scope_ref,channel,role,content,created_at,created_at_ts)
         VALUES ('m1',1,2,'key','p','principal','p','ui','user','first','95',95),
                ('m2',1,2,'key','p','principal','p','ui','assistant','second','105',105);",
    )
    .unwrap();
    for _ in 0..2 {
        assert_eq!(missing_turn_task_ids(&db).unwrap(), vec!["b", "a"]);
    }
    let plan = db
        .prepare(concat!(
            "EXPLAIN QUERY PLAN ",
            include_str!("missing_turn_candidates.sql")
        ))
        .unwrap()
        .query_map([], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .join("\n");
    for index in ["idx_memory_jobs_source_task", "idx_memories_turn_window"] {
        assert!(
            plan.lines()
                .any(|line| line.contains("SEARCH") && line.contains(index)),
            "{plan}"
        );
    }
}
