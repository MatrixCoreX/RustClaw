use super::schema::{
    rebuild_auth_keys_for_flexible_roles, rebuild_channel_tables_for_ui,
    rebuild_task_message_id_as_text,
};
use super::*;
use super::{
    get_auth_key_value_by_id_from_db, normalize_auth_key_role, rebind_user_key_references,
    upsert_webd_login_account, verify_webd_password_login,
};
use rusqlite::{params, Connection};

#[path = "auth_identity_lifecycle_tests.rs"]
mod identity_lifecycle;

#[path = "auth_key_atomicity_tests.rs"]
mod atomicity;

fn auth_lifecycle_test_state() -> AppState {
    let state = AppState::test_default_with_fixture_provider();
    let db = state.core.db.get().expect("main db");
    db.execute_batch(crate::INIT_SQL).expect("base schema");
    crate::ensure_schedule_schema(&db).expect("schedule schema");
    crate::ensure_memory_schema(&db).expect("memory schema");
    crate::ensure_channel_schema(&db).expect("channel schema");
    crate::ensure_task_lease_schema(&db).expect("task lease schema");
    ensure_key_auth_schema(&db).expect("auth schema");
    crate::repo::child_task_graph::ensure_child_task_graph_schema(&db).expect("child task schema");
    crate::memory::indexing::ensure_retrieval_schema(&db).expect("retrieval schema");
    crate::repo::ensure_principal_ownership_schema(&db).expect("principal ownership schema");
    drop(db);
    state
}

fn seed_kb_user_data(state: &AppState, user_key: &str) {
    let db = state
        .core
        .skill_storage
        .pool_for("kb")
        .expect("KB owner")
        .get()
        .expect("KB db");
    db.execute(
        "INSERT INTO kb_namespaces
            (owner_user_key, namespace, updated_at_epoch, next_chunk_seq,
             revision, parser_version, chunker_version, embedding_version)
         VALUES (?1, 'docs', 1, 1, 1, 'plain-v1', 'chars-v1', 'none')",
        params![user_key],
    )
    .expect("seed KB namespace");
    db.execute(
        "INSERT INTO memory_retrieval_index (
            source_kind, source_ref, user_id, chat_id, user_key, memory_kind,
            search_text, metadata_json, created_at_ts, updated_at_ts
         ) VALUES (
            'kb_doc', ?1, 0, 0, ?2, 'knowledge_doc', 'manual', ?3, 1, 1
         )",
        params![
            format!("kb:{user_key}:docs:chunk-1"),
            user_key,
            serde_json::json!({
                "owner_user_key": user_key,
                "namespace": "docs"
            })
            .to_string()
        ],
    )
    .expect("seed KB retrieval row");
}

fn kb_user_row_counts(state: &AppState, user_key: &str) -> (i64, i64) {
    let db = state
        .core
        .skill_storage
        .pool_for("kb")
        .expect("KB owner")
        .get()
        .expect("KB db");
    let namespaces = db
        .query_row(
            "SELECT COUNT(*) FROM kb_namespaces WHERE owner_user_key = ?1",
            params![user_key],
            |row| row.get(0),
        )
        .expect("count KB namespaces");
    let retrieval = db
        .query_row(
            "SELECT COUNT(*) FROM memory_retrieval_index WHERE user_key = ?1",
            params![user_key],
            |row| row.get(0),
        )
        .expect("count KB retrieval rows");
    (namespaces, retrieval)
}

#[test]
fn rebuild_channel_tables_upgrades_channel_constraints_for_wechat() {
    let db = Connection::open_in_memory().expect("open sqlite");
    db.execute_batch(
        "CREATE TABLE tasks (
            task_id TEXT PRIMARY KEY,
            user_id INTEGER NOT NULL,
            chat_id INTEGER NOT NULL,
            channel TEXT NOT NULL DEFAULT 'telegram' CHECK (channel IN ('telegram', 'whatsapp', 'ui', 'feishu', 'lark')),
            external_user_id TEXT,
            external_chat_id TEXT,
            message_id INTEGER,
            user_key TEXT,
            kind TEXT NOT NULL CHECK (kind IN ('ask', 'run_skill', 'admin')),
            payload_json TEXT NOT NULL,
            status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'succeeded', 'failed', 'canceled', 'timeout')),
            result_json TEXT,
            error_text TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE TABLE scheduled_jobs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            job_id TEXT NOT NULL UNIQUE,
            user_id INTEGER NOT NULL,
            chat_id INTEGER NOT NULL,
            channel TEXT NOT NULL DEFAULT 'telegram' CHECK (channel IN ('telegram', 'whatsapp', 'ui', 'feishu', 'lark')),
            external_user_id TEXT,
            external_chat_id TEXT,
            user_key TEXT,
            schedule_type TEXT NOT NULL CHECK (schedule_type IN ('once', 'daily', 'weekly', 'interval', 'cron')),
            run_at INTEGER,
            time_of_day TEXT,
            weekday INTEGER,
            every_minutes INTEGER,
            cron_expr TEXT,
            timezone TEXT NOT NULL,
            task_kind TEXT NOT NULL CHECK (task_kind IN ('ask', 'run_skill')),
            task_payload_json TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
            notify_on_success INTEGER NOT NULL DEFAULT 1,
            notify_on_failure INTEGER NOT NULL DEFAULT 1,
            last_run_at TEXT,
            next_run_at INTEGER,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE TABLE memories (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id INTEGER NOT NULL,
            chat_id INTEGER NOT NULL,
            user_key TEXT,
            channel TEXT NOT NULL DEFAULT 'telegram' CHECK (channel IN ('telegram', 'whatsapp', 'ui', 'feishu', 'lark')),
            external_chat_id TEXT,
            role TEXT NOT NULL CHECK (role IN ('user', 'assistant')),
            content TEXT NOT NULL,
            created_at TEXT NOT NULL,
            created_at_ts INTEGER NOT NULL DEFAULT 0,
            memory_type TEXT NOT NULL DEFAULT 'generic',
            salience REAL NOT NULL DEFAULT 0.5,
            is_instructional INTEGER NOT NULL DEFAULT 0,
            safety_flag TEXT NOT NULL DEFAULT 'normal'
        );",
    )
    .expect("create legacy tables");

    rebuild_channel_tables_for_ui(&db).expect("rebuild channel tables");

    let sql: String = db
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'tasks'",
            [],
            |row| row.get(0),
        )
        .expect("read tasks schema");
    assert!(
        sql.contains("'wechat'"),
        "tasks schema should allow wechat: {sql}"
    );
    let scheduled_sql: String = db
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'scheduled_jobs'",
            [],
            |row| row.get(0),
        )
        .expect("read scheduled_jobs schema");
    assert!(
        scheduled_sql.contains("isolation_profile"),
        "scheduled_jobs schema should preserve automation isolation profile: {scheduled_sql}"
    );
    assert!(
        scheduled_sql.contains("permission_policy_json"),
        "scheduled_jobs schema should preserve automation permission policy: {scheduled_sql}"
    );
    assert!(
        scheduled_sql.contains("thread_resume_enabled"),
        "scheduled_jobs schema should preserve automation thread resume flag: {scheduled_sql}"
    );
    assert!(
        scheduled_sql.contains("last_thread_task_id"),
        "scheduled_jobs schema should preserve automation thread task id: {scheduled_sql}"
    );

    db.execute(
        "INSERT INTO tasks (task_id, user_id, chat_id, channel, kind, payload_json, status, created_at, updated_at)
         VALUES ('t1', 1, 1, 'wechat', 'ask', '{}', 'queued', '1', '1')",
        [],
    )
    .expect("insert wechat task");
}

#[test]
fn task_message_id_migration_preserves_rows_indexes_and_foreign_keys() {
    let db = Connection::open_in_memory().expect("open sqlite");
    db.execute_batch(
        "PRAGMA foreign_keys = ON;
         CREATE TABLE tasks (
             task_id TEXT PRIMARY KEY,
             user_id INTEGER NOT NULL,
             chat_id INTEGER NOT NULL,
             channel TEXT NOT NULL,
             external_user_id TEXT,
             external_chat_id TEXT,
             message_id INTEGER,
             user_key TEXT,
             kind TEXT NOT NULL,
             payload_json TEXT NOT NULL,
             status TEXT NOT NULL,
             result_json TEXT,
             error_text TEXT,
             created_at TEXT NOT NULL,
             updated_at TEXT NOT NULL,
             lease_owner TEXT,
             lease_expires_at INTEGER NOT NULL DEFAULT 0,
             claim_attempt INTEGER NOT NULL DEFAULT 0,
             claimed_at INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX idx_tasks_test_status ON tasks(status, created_at);
         CREATE TABLE task_children (
             task_id TEXT NOT NULL,
             FOREIGN KEY (task_id) REFERENCES tasks(task_id) ON DELETE CASCADE
         );
         INSERT INTO tasks (
             task_id, user_id, chat_id, channel, external_user_id, external_chat_id,
             message_id, user_key, kind, payload_json, status, result_json, error_text,
             created_at, updated_at, lease_owner, lease_expires_at, claim_attempt, claimed_at
         ) VALUES (
             'task-1', 7, 8, 'feishu', 'open-1', 'chat-1', 'message-1', 'key-1',
             'ask', '{}', 'running', NULL, NULL, '100', '101', 'worker-1', 200, 2, 99
         );
         CREATE TRIGGER trg_tasks_test_update
         AFTER UPDATE ON tasks
         BEGIN
             SELECT NEW.task_id;
         END;
         INSERT INTO task_children (task_id) VALUES ('task-1');",
    )
    .expect("create legacy task schema");

    rebuild_task_message_id_as_text(&db).expect("migrate message id affinity");
    rebuild_task_message_id_as_text(&db).expect("migration is idempotent");

    let affinity: String = db
        .query_row(
            "SELECT type FROM pragma_table_info('tasks') WHERE name = 'message_id'",
            [],
            |row| row.get(0),
        )
        .expect("message id affinity");
    let idempotency_column_count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('tasks') WHERE name = 'idempotency_key'",
            [],
            |row| row.get(0),
        )
        .expect("idempotency column count");
    let task: (String, String, i64, i64, i64) = db
        .query_row(
            "SELECT message_id, lease_owner, lease_expires_at, claim_attempt, claimed_at
             FROM tasks WHERE task_id = 'task-1'",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .expect("migrated task");
    let child_count: i64 = db
        .query_row("SELECT COUNT(*) FROM task_children", [], |row| row.get(0))
        .expect("child count");
    let index_count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='idx_tasks_test_status'",
            [],
            |row| row.get(0),
        )
        .expect("index count");
    let trigger_count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='trigger' AND name='trg_tasks_test_update'",
            [],
            |row| row.get(0),
        )
        .expect("trigger count");
    let violation_count: i64 = db
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })
        .expect("foreign key check");

    assert_eq!(affinity, "TEXT");
    assert_eq!(idempotency_column_count, 1);
    assert_eq!(
        task,
        ("message-1".to_string(), "worker-1".to_string(), 200, 2, 99)
    );
    assert_eq!(child_count, 1);
    assert_eq!(index_count, 1);
    assert_eq!(trigger_count, 1);
    assert_eq!(violation_count, 0);
}

#[test]
fn legacy_task_schema_runs_base_init_before_idempotency_upgrade() {
    let db = Connection::open_in_memory().expect("open sqlite");
    db.execute_batch(
        "CREATE TABLE tasks (
             task_id TEXT PRIMARY KEY,
             user_id INTEGER NOT NULL,
             chat_id INTEGER NOT NULL,
             channel TEXT NOT NULL,
             message_id TEXT,
             kind TEXT NOT NULL,
             payload_json TEXT NOT NULL,
             status TEXT NOT NULL,
             result_json TEXT,
             error_text TEXT,
             created_at TEXT NOT NULL,
             updated_at TEXT NOT NULL
         );",
    )
    .expect("create legacy tasks table");

    db.execute_batch(crate::INIT_SQL)
        .expect("base init remains compatible with an existing tasks table");
    crate::ensure_schedule_schema(&db).expect("upgrade schedule schema");
    crate::ensure_memory_schema(&db).expect("upgrade memory schema");
    crate::ensure_channel_schema(&db).expect("upgrade channel schema");
    crate::ensure_task_lease_schema(&db).expect("upgrade task lease schema");
    ensure_key_auth_schema(&db).expect("install task idempotency upgrade");

    let idempotency_column_count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('tasks') WHERE name = 'idempotency_key'",
            [],
            |row| row.get(0),
        )
        .expect("idempotency column count");
    let idempotency_index_count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master
             WHERE type = 'index' AND name = 'idx_tasks_idempotency_key'",
            [],
            |row| row.get(0),
        )
        .expect("idempotency index count");

    assert_eq!(idempotency_column_count, 1);
    assert_eq!(idempotency_index_count, 1);
    let lookup: String = db
        .query_row(
            "EXPLAIN QUERY PLAN SELECT MAX(recent.claimed_at) FROM tasks recent
         WHERE recent.user_id = ?1 AND recent.claimed_at > 0",
            [42_i64],
            |row| row.get(3),
        )
        .expect("explain latest claim lookup on upgraded database");
    assert!(lookup.contains("idx_tasks_user_last_claim"), "{lookup}");
}

#[test]
fn get_auth_key_value_by_id_returns_full_key() {
    let db = Connection::open_in_memory().expect("open sqlite");
    db.execute_batch(crate::KEY_AUTH_UPGRADE_SQL)
        .expect("create auth schema");
    db.execute(
        "INSERT INTO auth_keys (user_key, role, enabled, created_at, last_used_at)
         VALUES (?1, 'admin', 1, '123', NULL)",
        params!["rk-full-key-value"],
    )
    .expect("insert auth key");

    let resolved = get_auth_key_value_by_id_from_db(&db, 1).expect("query key");
    assert_eq!(resolved.as_deref(), Some("rk-full-key-value"));
}

#[test]
fn ensure_bootstrap_admin_key_creates_default_webd_login_for_empty_db() {
    let db = Connection::open_in_memory().expect("open sqlite");
    db.execute_batch(crate::KEY_AUTH_UPGRADE_SQL)
        .expect("create auth schema");
    db.execute_batch(crate::WEBD_LOGIN_SQL)
        .expect("create webd login schema");

    let created = ensure_bootstrap_admin_key(&db)
        .expect("bootstrap admin key")
        .expect("created credentials");
    let created_key = created.admin_user_key.expect("created key");
    let created_password = created.webd_password.expect("created password");
    assert_eq!(created.webd_username.as_deref(), Some("admin"));
    assert_eq!(created_password, "654321");

    let login_key = verify_webd_password_login(&db, "admin", &created_password)
        .expect("verify generated webd login");
    assert_eq!(login_key.as_deref(), Some(created_key.as_str()));
    let stored_hash: String = db
        .query_row(
            "SELECT password_hash FROM webd_login_accounts WHERE username = 'admin'",
            [],
            |row| row.get(0),
        )
        .expect("stored password hash");
    assert!(stored_hash.starts_with("$argon2id$"));
    assert_ne!(stored_hash, created_password);
    assert!(verify_webd_password_login(&db, "admin", "wrong-password")
        .expect("reject wrong password")
        .is_none());
    assert!(ensure_bootstrap_admin_key(&db)
        .expect("repeat bootstrap")
        .is_none());
    assert_eq!(
        verify_webd_password_login(&db, "admin", "654321").expect("login after restart"),
        Some(created_key)
    );
}

#[test]
fn ensure_bootstrap_admin_key_backfills_default_webd_login_for_existing_admin() {
    let db = Connection::open_in_memory().expect("open sqlite");
    db.execute_batch(crate::KEY_AUTH_UPGRADE_SQL)
        .expect("create auth schema");
    db.execute_batch(crate::WEBD_LOGIN_SQL)
        .expect("create webd login schema");
    db.execute(
        "INSERT INTO auth_keys (user_key, role, enabled, created_at, last_used_at)
         VALUES (?1, 'admin', 1, '123', NULL)",
        params!["rk-existing-admin"],
    )
    .expect("insert existing admin key");

    let created = ensure_bootstrap_admin_key(&db)
        .expect("bootstrap admin key")
        .expect("backfilled credentials");

    assert_eq!(created.admin_user_key, None);
    assert_ne!(created.webd_password.as_deref(), Some("654321"));
    let login_key = verify_webd_password_login(
        &db,
        "admin",
        created
            .webd_password
            .as_deref()
            .expect("generated password"),
    )
    .expect("verify generated webd login");
    assert_eq!(login_key.as_deref(), Some("rk-existing-admin"));
    assert!(verify_webd_password_login(&db, "admin", "654321")
        .expect("reject initial password on existing installation")
        .is_none());
}

#[test]
fn ensure_bootstrap_admin_key_preserves_customized_and_disabled_logins() {
    for enabled in [true, false] {
        let db = Connection::open_in_memory().expect("open sqlite");
        db.execute_batch(crate::KEY_AUTH_UPGRADE_SQL)
            .expect("create auth schema");
        db.execute_batch(crate::WEBD_LOGIN_SQL)
            .expect("create webd login schema");
        let created = ensure_bootstrap_admin_key(&db)
            .expect("bootstrap admin key")
            .expect("created credentials");
        let key = created.admin_user_key.expect("created key");
        let password = "customized-login-password";
        upsert_webd_login_account(&db, "admin", password, &key).expect("change password");
        db.execute(
            "UPDATE webd_login_accounts SET enabled = ?1 WHERE username = 'admin'",
            params![enabled],
        )
        .expect("set login state");
        let before: (String, bool) = db
            .query_row(
                "SELECT password_hash, enabled FROM webd_login_accounts WHERE username = 'admin'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("read original login");

        assert!(ensure_bootstrap_admin_key(&db)
            .expect("bootstrap existing installation")
            .is_none());
        let after: (String, bool) = db
            .query_row(
                "SELECT password_hash, enabled FROM webd_login_accounts WHERE username = 'admin'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("read preserved login");
        assert_eq!(after, before);
        assert_eq!(
            verify_webd_password_login(&db, "admin", password).expect("verify custom login"),
            enabled.then_some(key)
        );
        assert!(verify_webd_password_login(&db, "admin", "654321")
            .expect("reject initial password")
            .is_none());
    }
}

#[test]
fn normalize_auth_key_role_supports_builtin_and_custom_values() {
    assert_eq!(normalize_auth_key_role("admin").expect("admin"), "admin");
    assert_eq!(normalize_auth_key_role("USER").expect("user"), "user");
    assert_eq!(normalize_auth_key_role(" guest ").expect("guest"), "guest");
    assert_eq!(
        normalize_auth_key_role("finance_viewer").expect("custom"),
        "finance_viewer"
    );
}

#[test]
fn admin_rotation_rebinds_crypto_and_kb_storage() {
    let state = auth_lifecycle_test_state();
    let old_user_key = "rk-admin-old";
    {
        let db = state.core.db.get().expect("main db");
        db.execute(
            "INSERT INTO auth_keys (user_key, role, enabled, created_at, last_used_at)
             VALUES (?1, 'admin', 1, '123', NULL)",
            params![old_user_key],
        )
        .expect("seed admin key");
        ensure_principal_identity_schema(&db).expect("backfill admin principal");
    }
    let old_identity = resolve_auth_identity_by_key(&state, old_user_key)
        .expect("resolve old admin")
        .expect("old admin identity");
    {
        let db = state.core.db.get().expect("main db");
        db.execute(
            "INSERT INTO memory_runtime_settings (
                setting_key, setting_scope, principal_id, use_mode, generate_mode,
                external_context_policy, revision, policy_digest, updated_at,
                updated_by_principal_id
             ) VALUES (?1, 'principal', ?2, 'disabled', 'enabled', 'inherit', 1,
                       'fixture', '1', ?2)",
            params![
                format!("principal:{}", old_identity.principal_id),
                old_identity.principal_id
            ],
        )
        .expect("seed principal memory settings");
    }
    super::super::crypto_storage::upsert_for_user_key(
        &state,
        old_user_key,
        "okx",
        "api-key",
        "api-secret",
        None,
    )
    .expect("seed crypto credential");
    seed_kb_user_data(&state, old_user_key);

    let new_user_key = create_auth_key(&state, "admin").expect("rotate admin key");
    let new_identity = resolve_auth_identity_by_key(&state, &new_user_key)
        .expect("resolve new admin")
        .expect("new admin identity");
    assert_eq!(new_identity.principal_id, old_identity.principal_id);
    let settings_principal: String = state
        .core
        .db
        .get()
        .expect("main db")
        .query_row(
            "SELECT principal_id FROM memory_runtime_settings
             WHERE setting_key = ?1",
            [format!("principal:{}", new_identity.principal_id)],
            |row| row.get(0),
        )
        .expect("principal settings after rotation");
    assert_eq!(settings_principal, new_identity.principal_id);

    assert_eq!(
        super::super::crypto_storage::credential_context_for_user_key(&state, old_user_key)
            .expect("old crypto context"),
        serde_json::json!({})
    );
    assert_eq!(
        super::super::crypto_storage::credential_context_for_user_key(&state, &new_user_key)
            .expect("new crypto context")["okx"]["api_secret"],
        "api-secret"
    );
    assert_eq!(kb_user_row_counts(&state, old_user_key), (0, 0));
    assert_eq!(kb_user_row_counts(&state, &new_user_key), (1, 1));

    let kb = state
        .core
        .skill_storage
        .pool_for("kb")
        .expect("KB owner")
        .get()
        .expect("KB db");
    let (owner_user_key, source_ref, metadata): (String, String, String) = kb
        .query_row(
            "SELECT n.owner_user_key, r.source_ref, r.metadata_json
             FROM kb_namespaces n
             JOIN memory_retrieval_index r ON r.user_key = n.owner_user_key
             WHERE n.owner_user_key = ?1",
            params![new_user_key],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("read rebound KB identities");
    assert_eq!(owner_user_key, new_user_key);
    assert!(source_ref.contains(&new_user_key));
    assert!(metadata.contains(&new_user_key));
}

#[test]
fn deleting_auth_key_removes_only_its_skill_owned_data() {
    let state = auth_lifecycle_test_state();
    let deleted_user_key = create_auth_key(&state, "user").expect("create deleted user");
    let retained_user_key = create_auth_key(&state, "user").expect("create retained user");
    for user_key in [&deleted_user_key, &retained_user_key] {
        super::super::crypto_storage::upsert_for_user_key(
            &state,
            user_key,
            "okx",
            "api-key",
            "api-secret",
            None,
        )
        .expect("seed crypto credential");
        seed_kb_user_data(&state, user_key);
    }
    let key_id = {
        let db = state.core.db.get().expect("main db");
        db.query_row(
            "SELECT rowid FROM auth_keys WHERE user_key = ?1",
            params![deleted_user_key],
            |row| row.get::<_, i64>(0),
        )
        .expect("deleted key id")
    };

    assert!(delete_auth_key_by_id(&state, key_id, "rk-separate-actor").expect("delete auth key"));

    assert_eq!(
        super::super::crypto_storage::credential_context_for_user_key(&state, &deleted_user_key)
            .expect("deleted crypto context"),
        serde_json::json!({})
    );
    assert_eq!(kb_user_row_counts(&state, &deleted_user_key), (0, 0));
    assert_eq!(kb_user_row_counts(&state, &retained_user_key), (1, 1));
    assert_ne!(
        super::super::crypto_storage::credential_context_for_user_key(&state, &retained_user_key)
            .expect("retained crypto context"),
        serde_json::json!({})
    );
}

#[test]
fn factory_reset_clears_skill_owned_data_and_recreates_one_admin() {
    let state = auth_lifecycle_test_state();
    let user_key = create_auth_key(&state, "user").expect("create user");
    super::super::crypto_storage::upsert_for_user_key(
        &state,
        &user_key,
        "okx",
        "api-key",
        "api-secret",
        None,
    )
    .expect("seed crypto credential");
    seed_kb_user_data(&state, &user_key);

    {
        let db = state.core.db.get().expect("main db");
        crate::memory::jobs::ensure_memory_job_schema(&db).expect("memory runtime schema");
        db.execute(
            "INSERT INTO memory_jobs(job_id, job_kind, principal_id, scope_kind,
            scope_ref, source_digest, eligibility_json, settings_revision, policy_digest,
            provider_name, provider_type, model_name, model_capability_digest, status,
            not_before_ts, created_at_ts, updated_at_ts)
            SELECT 'reset-output','extract',principal_id,'principal',principal_id,
                'digest','{}',1,'policy','provider','type','model','capability','retry_wait',0,0,0
            FROM auth_keys WHERE user_key = ?1",
            [&user_key],
        )
        .unwrap();
        db.execute(
            "INSERT INTO memory_generation_outputs(job_id, principal_id, response_text,
            response_digest, prompt_digest, created_at_ts)
            SELECT job_id, principal_id, 'private staging fixture','digest','prompt',0
            FROM memory_jobs WHERE job_id = 'reset-output'",
            [],
        )
        .unwrap();
    }

    let result = factory_reset_auth_state(&state).expect("factory reset");

    assert_eq!(result.exchange_credentials_deleted, 1);
    assert_eq!(
        super::super::crypto_storage::credential_context_for_user_key(&state, &user_key)
            .expect("cleared crypto context"),
        serde_json::json!({})
    );
    assert_eq!(kb_user_row_counts(&state, &user_key), (0, 0));
    let db = state.core.db.get().expect("main db");
    let staged: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM memory_generation_outputs",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(staged, 0);
    let (count, admin_key): (i64, String) = db
        .query_row(
            "SELECT COUNT(*), MAX(user_key) FROM auth_keys WHERE role = 'admin'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("admin after reset");
    assert_eq!(count, 1);
    assert_eq!(admin_key, result.admin_user_key);
    assert_eq!(
        verify_webd_password_login(&db, "admin", &result.webd_password)
            .expect("verify reset login")
            .as_deref(),
        Some(result.admin_user_key.as_str())
    );
}

#[test]
fn rebuild_auth_keys_for_flexible_roles_allows_guest_and_custom_roles() {
    let db = Connection::open_in_memory().expect("open sqlite");
    db.execute_batch(
        "CREATE TABLE auth_keys (
            user_key     TEXT PRIMARY KEY,
            role         TEXT NOT NULL CHECK (role IN ('admin', 'user')),
            enabled      INTEGER NOT NULL DEFAULT 1,
            created_at   TEXT NOT NULL,
            last_used_at TEXT
        );",
    )
    .expect("create legacy auth_keys");

    rebuild_auth_keys_for_flexible_roles(&db).expect("rebuild auth_keys");

    db.execute(
        "INSERT INTO auth_keys (user_key, role, enabled, created_at, last_used_at)
         VALUES (?1, ?2, 1, '123', NULL)",
        params!["rk-guest", "guest"],
    )
    .expect("insert guest role");
    db.execute(
        "INSERT INTO auth_keys (user_key, role, enabled, created_at, last_used_at)
         VALUES (?1, ?2, 1, '124', NULL)",
        params!["rk-custom", "finance_viewer"],
    )
    .expect("insert custom role");
}

#[test]
fn rebind_user_key_references_updates_related_tables() {
    let mut db = Connection::open_in_memory().expect("open sqlite");
    db.execute_batch(
        "CREATE TABLE auth_keys (
            user_key     TEXT PRIMARY KEY,
            role         TEXT NOT NULL,
            enabled      INTEGER NOT NULL DEFAULT 1,
            created_at   TEXT NOT NULL,
            last_used_at TEXT
        );
        CREATE TABLE channel_bindings (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            channel TEXT NOT NULL,
            external_user_id TEXT,
            external_chat_id TEXT,
            user_key TEXT NOT NULL,
            bound_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE TABLE tasks (
            task_id TEXT PRIMARY KEY,
            user_key TEXT
        );
        CREATE TABLE scheduled_jobs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_key TEXT
        );
        CREATE TABLE memories (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_key TEXT
        );
        CREATE TABLE long_term_memories (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_key TEXT
        );
        CREATE TABLE audit_logs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_key TEXT
        );
        CREATE TABLE user_preferences (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_key TEXT
        );
        CREATE TABLE webd_login_accounts (
            username TEXT PRIMARY KEY,
            password_hash TEXT NOT NULL,
            user_key TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE TABLE pending_channel_bind_sessions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_key TEXT NOT NULL
        );",
    )
    .expect("create minimal tables");
    db.execute(
        "INSERT INTO auth_keys (user_key, role, enabled, created_at, last_used_at)
         VALUES (?1, 'admin', 1, '123', NULL)",
        params!["rk-old-admin"],
    )
    .expect("insert old admin");
    db.execute(
        "INSERT INTO channel_bindings (channel, external_user_id, external_chat_id, user_key, bound_at, updated_at)
         VALUES ('telegram', 'u1', 'c1', ?1, '1', '1')",
        params!["rk-old-admin"],
    )
    .expect("insert channel binding");
    db.execute(
        "INSERT INTO webd_login_accounts (username, password_hash, user_key, enabled, created_at, updated_at)
         VALUES ('admin', 'hash', ?1, 1, '1', '1')",
        params!["rk-old-admin"],
    )
    .expect("insert webd login");

    let tx = db.transaction().expect("begin tx");
    rebind_user_key_references(&tx, "rk-old-admin", "rk-new-admin").expect("rebind refs");
    tx.commit().expect("commit tx");

    let channel_binding_key: String = db
        .query_row(
            "SELECT user_key FROM channel_bindings WHERE channel = 'telegram' LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("read channel binding user_key");
    let webd_key: String = db
        .query_row(
            "SELECT user_key FROM webd_login_accounts WHERE username = 'admin' LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("read webd user_key");
    assert_eq!(channel_binding_key, "rk-new-admin");
    assert_eq!(webd_key, "rk-new-admin");
}

#[test]
fn upsert_webd_login_account_replaces_previous_username_for_same_key() {
    let db = Connection::open_in_memory().expect("open sqlite");
    db.execute_batch(crate::KEY_AUTH_UPGRADE_SQL)
        .expect("create auth schema");
    db.execute_batch(
        "CREATE TABLE webd_login_accounts (
            username TEXT PRIMARY KEY,
            password_hash TEXT NOT NULL,
            user_key TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );",
    )
    .expect("create webd_login_accounts");
    db.execute(
        "INSERT INTO auth_keys (user_key, role, enabled, created_at, last_used_at)
         VALUES (?1, 'user', 1, '123', NULL)",
        params!["rk-user-1"],
    )
    .expect("insert auth key");

    upsert_webd_login_account(&db, "alice", "password-one", "rk-user-1")
        .expect("create first username");
    upsert_webd_login_account(&db, "alice_new", "password-two", "rk-user-1")
        .expect("replace username");

    let usernames: Vec<String> = db
        .prepare("SELECT username FROM webd_login_accounts ORDER BY username")
        .expect("prepare usernames")
        .query_map([], |row| row.get::<_, String>(0))
        .expect("query usernames")
        .map(|row| row.expect("username row"))
        .collect();
    assert_eq!(usernames, vec!["alice_new".to_string()]);
    assert_eq!(
        verify_webd_password_login(&db, "alice_new", "password-two").expect("verify login"),
        Some("rk-user-1".to_string())
    );
}

#[test]
fn upsert_webd_login_account_rejects_username_used_by_another_key() {
    let db = Connection::open_in_memory().expect("open sqlite");
    db.execute_batch(crate::KEY_AUTH_UPGRADE_SQL)
        .expect("create auth schema");
    db.execute_batch(
        "CREATE TABLE webd_login_accounts (
            username TEXT PRIMARY KEY,
            password_hash TEXT NOT NULL,
            user_key TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );",
    )
    .expect("create webd_login_accounts");
    db.execute(
        "INSERT INTO auth_keys (user_key, role, enabled, created_at, last_used_at)
         VALUES (?1, 'user', 1, '123', NULL)",
        params!["rk-user-1"],
    )
    .expect("insert first auth key");
    db.execute(
        "INSERT INTO auth_keys (user_key, role, enabled, created_at, last_used_at)
         VALUES (?1, 'user', 1, '124', NULL)",
        params!["rk-user-2"],
    )
    .expect("insert second auth key");

    upsert_webd_login_account(&db, "alice", "password-one", "rk-user-1")
        .expect("create first username");
    let err = upsert_webd_login_account(&db, "alice", "password-two", "rk-user-2")
        .expect_err("reject duplicate username");
    assert!(
        err.to_string().contains("username already assigned"),
        "unexpected error: {err}"
    );
}

#[test]
fn pending_feishu_bind_session_lifecycle() {
    let mut db = Connection::open_in_memory().expect("open sqlite");
    db.execute_batch(crate::INIT_SQL)
        .expect("create base schema");
    crate::ensure_memory_schema(&db).expect("create memory schema");
    ensure_key_auth_schema(&db).expect("create auth schema");
    db.execute(
        "INSERT INTO auth_keys (user_key, role, enabled, created_at, last_used_at)
         VALUES (?1, 'user', 1, '123', NULL)",
        params!["rk-pending-session-user"],
    )
    .expect("insert auth key");

    let expires_at = (crate::now_ts().parse::<i64>().expect("current ts") + 600).to_string();
    let created = create_pending_channel_bind_session(
        &mut db,
        "feishu",
        "rk-pending-session-user",
        &expires_at,
    )
    .expect("create pending bind session");
    assert_eq!(created.channel, "feishu");
    assert_eq!(created.user_key, "rk-pending-session-user");
    assert_eq!(created.status, "pending");
    assert!(!created.bind_token.is_empty());

    let by_id = get_pending_channel_bind_session_by_id(&db, created.id)
        .expect("load by id")
        .expect("session by id");
    assert_eq!(by_id.bind_token, created.bind_token);

    let by_token = get_pending_channel_bind_session_by_token(&db, &created.bind_token)
        .expect("load by token")
        .expect("session by token");
    assert_eq!(by_token.id, created.id);

    let detected = mark_pending_channel_bind_session_detected(
        &mut db,
        created.id,
        "feishu-user-123",
        "feishu-chat-456",
    )
    .expect("mark detected");
    assert_eq!(detected.status, "detected");
    assert_eq!(
        detected.external_user_id.as_deref(),
        Some("feishu-user-123")
    );
    assert_eq!(
        detected.external_chat_id.as_deref(),
        Some("feishu-chat-456")
    );

    let bound = finalize_pending_channel_bind_session(&mut db, created.id)
        .expect("finalize pending bind session");
    assert_eq!(bound.status, "bound");

    let binding: (String, String, String, String) = db
        .query_row(
            "SELECT channel, external_user_id, external_chat_id, user_key
             FROM channel_bindings
             WHERE channel = 'feishu'
             ORDER BY id DESC
             LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .expect("read channel binding");
    assert_eq!(
        binding,
        (
            "feishu".to_string(),
            "feishu-user-123".to_string(),
            "feishu-chat-456".to_string(),
            "rk-pending-session-user".to_string(),
        )
    );

    let terminal = get_pending_channel_bind_session_by_id(&db, created.id)
        .expect("reload terminal session")
        .expect("terminal session");
    assert_eq!(terminal.status, "bound");
}

#[test]
fn direct_bind_finalizes_latest_pending_feishu_session() {
    let mut db = Connection::open_in_memory().expect("open sqlite");
    db.execute_batch(crate::INIT_SQL)
        .expect("create base schema");
    crate::ensure_memory_schema(&db).expect("create memory schema");
    ensure_key_auth_schema(&db).expect("create auth schema");
    db.execute(
        "INSERT INTO auth_keys (user_key, role, enabled, created_at, last_used_at)
         VALUES (?1, 'user', 1, '123', NULL)",
        params!["rk-direct-bind-user"],
    )
    .expect("insert auth key");

    let expires_at = (crate::now_ts().parse::<i64>().expect("current ts") + 600).to_string();
    let created =
        create_pending_channel_bind_session(&mut db, "feishu", "rk-direct-bind-user", &expires_at)
            .expect("create pending bind session");
    assert_eq!(created.status, "pending");
    assert!(created.external_user_id.is_none());
    assert!(created.external_chat_id.is_none());

    finalize_latest_pending_channel_bind_session_for_user(
        &mut db,
        "feishu",
        "rk-direct-bind-user",
        Some("ou-direct-bind"),
        Some("oc-direct-bind"),
    )
    .expect("finalize latest pending session");

    let terminal = get_pending_channel_bind_session_by_id(&db, created.id)
        .expect("reload terminal session")
        .expect("terminal session");
    assert_eq!(terminal.status, "bound");
    assert_eq!(terminal.external_user_id.as_deref(), Some("ou-direct-bind"));
    assert_eq!(terminal.external_chat_id.as_deref(), Some("oc-direct-bind"));
}
