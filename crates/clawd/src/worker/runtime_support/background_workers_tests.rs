use serde_json::{json, Value};
use uuid::Uuid;

use super::*;

#[path = "background_test_fixtures.rs"]
mod fixtures;

#[path = "background_blocking_tests.rs"]
mod blocking;

#[path = "background_retention_duration_tests.rs"]
mod duration_bounds;

#[test]
fn terminal_delivery_retry_delay_is_bounded_and_increases() {
    assert_eq!(channel_terminal_delivery_retry_delay(5, 1), 5);
    assert_eq!(channel_terminal_delivery_retry_delay(5, 2), 10);
    assert_eq!(channel_terminal_delivery_retry_delay(5, 7), 300);
    assert_eq!(channel_terminal_delivery_retry_delay(30, u32::MAX), 300);
    assert!(!channel_terminal_delivery_retry_budget_exhausted(96));
    assert!(channel_terminal_delivery_retry_budget_exhausted(97));
}

fn test_state() -> crate::AppState {
    let mut state = crate::AppState::test_default_with_fixture_provider().with_seeded_db_schema();
    fixtures::isolate_workspace(&mut state);
    {
        let db = state.core.db.get().expect("get db");
        crate::memory::indexing::ensure_retrieval_schema(&db)
            .expect("ensure memory retrieval schema");
        crate::memory::scope::ensure_memory_scope_schema(&db).expect("ensure memory scope schema");
        crate::repo::ensure_channel_delivery_outbox_schema(&db).expect("ensure terminal outbox");
        crate::repo::ensure_conversation_reply_item_schema(&db).expect("ensure reply outbox");
    }
    state
}

fn checkpoint_result(checkpoint_id: &str, next_check_after: i64) -> Value {
    json!({
        "task_lifecycle": {
            "schema_version": 1,
            "state": "waiting",
            "checkpoint_id": checkpoint_id,
            "next_check_after": next_check_after,
        },
        "task_checkpoint": {
            "schema_version": 1,
            "checkpoint_id": checkpoint_id,
            "boundary_context": {"route_gate_kind": "execute"},
            "observations": [],
            "evidence_refs": [],
            "artifact_refs": [],
            "completed_side_effect_refs": [],
            "budget": {
                "round": 1,
                "step": 1,
                "llm_calls": 1,
                "tool_calls": 0,
                "elapsed_ms": 100,
            },
            "resume_entrypoint": "next_planner_round",
        }
    })
}

fn insert_task_with_kind(
    state: &AppState,
    task_id: &str,
    kind: &str,
    status: &str,
    result: Option<&Value>,
) {
    let db = state.core.db.get().expect("get db");
    db.execute(
        "INSERT INTO tasks (
            task_id, user_id, chat_id, user_key, channel, kind, payload_json,
            status, result_json, error_text, created_at, updated_at,
            lease_owner, lease_expires_at, claim_attempt, claimed_at
        ) VALUES (
            ?1, 42, 7, 'test-key', 'ui', ?2, ?3,
            ?4, ?5, NULL, '1', '1', NULL, 0, 0, 0
        )",
        rusqlite::params![
            task_id,
            kind,
            json!({
                "text": "scheduled fixture",
                "conversation_id": "chat-history-preserved"
            })
            .to_string(),
            status,
            result.map(Value::to_string),
        ],
    )
    .expect("insert task");
}

fn insert_task(state: &AppState, task_id: &str, status: &str, result: Option<&Value>) {
    insert_task_with_kind(state, task_id, "ask", status, result);
}

fn insert_due_job(state: &AppState, job_id: &str, task_id: &str, next_run_at: i64) {
    let db = state.core.db.get().expect("get db");
    db.execute(
        "INSERT INTO scheduled_jobs (
            job_id, user_id, chat_id, user_key, principal_id, channel, schedule_type,
            every_minutes, timezone, task_kind, task_payload_json, enabled,
            notify_on_success, notify_on_failure, next_run_at, isolation_profile,
            permission_policy_json, thread_resume_enabled, last_thread_task_id,
            created_at, updated_at
        ) VALUES (
            ?1, 42, 7, 'test-key',
            (SELECT principal_id FROM auth_keys WHERE user_key = 'test-key'),
            'ui', 'interval',
            5, 'UTC', 'ask', ?2, 1,
            1, 1, ?3, 'local_current_workspace',
            '{}', 1, ?4, '1', '1'
        )",
        rusqlite::params![
            job_id,
            json!({"text": "scheduled fixture"}).to_string(),
            next_run_at,
            task_id,
        ],
    )
    .expect("insert scheduled job");
}

fn task_result(state: &AppState, task_id: &str) -> Value {
    let db = state.core.db.get().expect("get db");
    let raw: String = db
        .query_row(
            "SELECT result_json FROM tasks WHERE task_id = ?1",
            rusqlite::params![task_id],
            |row| row.get(0),
        )
        .expect("read task result");
    serde_json::from_str(&raw).expect("parse task result")
}

#[test]
fn cleanup_removes_cost_ledger_rows_after_task_retention_removes_owner() {
    let state = test_state();
    let task_id = format!("task-cost-cleanup-{}", Uuid::new_v4().simple());
    insert_task_with_kind(&state, &task_id, "run_skill", "succeeded", Some(&json!({})));
    crate::task_event_transport::publish_event(
        &state,
        &task_id,
        "task_final",
        json!({"status": "succeeded"}),
    )
    .expect("publish archived event");
    {
        let db = state.core.db.get().expect("get db");
        db.execute(
            "INSERT INTO llm_cost_ledger (
                task_id, user_id, provider, model, logical_call_index, prompt_label,
                provider_status, cost_status, estimated_cost_usd_nanos, record_json,
                created_at_ts
             ) VALUES (?1, 42, 'vendor-primary', 'model-a', 1, 'plan',
                       'ok', 'known', 1000, '{}', 1)",
            rusqlite::params![task_id],
        )
        .expect("insert cost ledger row");
    }

    cleanup_once(&state).expect("run cleanup");

    let db = state.core.db.get().expect("get db");
    let task_count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM tasks WHERE task_id=?1",
            rusqlite::params![task_id],
            |row| row.get(0),
        )
        .expect("count retained task");
    let cost_count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM llm_cost_ledger WHERE task_id=?1",
            rusqlite::params![task_id],
            |row| row.get(0),
        )
        .expect("count retained cost rows");
    let archived_event_count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM task_event_archive WHERE task_id=?1",
            rusqlite::params![task_id],
            |row| row.get(0),
        )
        .expect("count retained archive rows");
    let archived_snapshot_count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM task_event_snapshots WHERE task_id=?1",
            rusqlite::params![task_id],
            |row| row.get(0),
        )
        .expect("count retained snapshot rows");
    assert_eq!(task_count, 0);
    assert_eq!(cost_count, 0);
    assert_eq!(archived_event_count, 0);
    assert_eq!(archived_snapshot_count, 0);
}

#[test]
fn cleanup_preserves_conversation_tasks_for_user_controlled_history() {
    let mut state = test_state();
    state.policy.maintenance.tasks_max_rows = 0;
    let conversation_task_id = format!("task-chat-history-{}", Uuid::new_v4().simple());
    let transient_task_id = format!("task-transient-{}", Uuid::new_v4().simple());
    insert_task(&state, &conversation_task_id, "succeeded", Some(&json!({})));
    insert_task_with_kind(
        &state,
        &transient_task_id,
        "run_skill",
        "succeeded",
        Some(&json!({})),
    );

    cleanup_once(&state).expect("run cleanup");

    let db = state.core.db.get().expect("get db");
    let conversation_count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM tasks WHERE task_id=?1",
            rusqlite::params![conversation_task_id],
            |row| row.get(0),
        )
        .expect("count conversation task");
    let transient_count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM tasks WHERE task_id=?1",
            rusqlite::params![transient_task_id],
            |row| row.get(0),
        )
        .expect("count transient task");
    assert_eq!(conversation_count, 1);
    assert_eq!(transient_count, 0);
}

#[test]
fn cleanup_limits_each_expired_task_pass_to_a_fixed_batch() {
    let mut state = test_state();
    state.policy.maintenance.tasks_max_rows = 10_000;
    let total = MAINTENANCE_DELETE_BATCH_SIZE as usize + 5;
    for index in 0..total {
        insert_task_with_kind(
            &state,
            &format!("task-batched-cleanup-{index:04}"),
            "run_skill",
            "succeeded",
            Some(&json!({})),
        );
    }

    cleanup_once(&state).expect("run bounded cleanup");

    let db = state.core.db.get().expect("get db");
    let remaining: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM tasks WHERE task_id LIKE 'task-batched-cleanup-%'",
            [],
            |row| row.get(0),
        )
        .expect("count remaining tasks");
    assert_eq!(remaining, 5);
}

#[test]
fn cleanup_preserves_active_nonconversation_tasks_under_age_and_count_limits() {
    for age_policy in [true, false] {
        let mut state = test_state();
        state.policy.maintenance.tasks_max_rows = if age_policy { 10_000 } else { 0 };
        for status in ["queued", "running"] {
            insert_task_with_kind(&state, status, "run_skill", status, Some(&json!({})));
        }
        insert_task_with_kind(
            &state,
            "finished",
            "run_skill",
            "succeeded",
            Some(&json!({})),
        );
        if !age_policy {
            state
                .core
                .db
                .get()
                .unwrap()
                .execute(
                    "UPDATE tasks SET created_at=?1, updated_at=?1",
                    [crate::now_ts()],
                )
                .unwrap();
        }
        cleanup_once(&state).unwrap();
        let db = state.core.db.get().unwrap();
        let mut statement = db
            .prepare("SELECT task_id FROM tasks ORDER BY task_id")
            .unwrap();
        let retained = statement
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            retained,
            vec!["queued", "running"],
            "age_policy={age_policy}"
        );
    }
}

#[test]
fn cleanup_preserves_cancellation_until_execution_settles() {
    let state = test_state();
    insert_task_with_kind(
        &state,
        "cancel-pending",
        "run_skill",
        "canceled",
        Some(&json!({"task_lifecycle":{"state":"cancel_requested"}})),
    );
    insert_task_with_kind(
        &state,
        "cancel-settled",
        "run_skill",
        "canceled",
        Some(&json!({"task_lifecycle":{"state":"cancelled"}})),
    );
    cleanup_once(&state).unwrap();
    let db = state.core.db.get().unwrap();
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM tasks WHERE task_id='cancel-pending'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM tasks WHERE task_id='cancel-settled'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn cleanup_preserves_unfinished_terminal_delivery_under_both_policies() {
    for age_policy in [true, false] {
        let mut state = test_state();
        state.policy.maintenance.tasks_max_rows = if age_policy { 10_000 } else { 0 };
        for status in ["pending", "dispatching", "completed", "failed"] {
            insert_task_with_kind(&state, status, "run_skill", "succeeded", Some(&json!({})));
            state.core.db.get().unwrap().execute(
                "INSERT INTO channel_terminal_delivery_outbox(task_id,state,created_at_ts,updated_at_ts) VALUES (?1,?1,1,1)",
                [status],
            ).unwrap();
        }
        if !age_policy {
            state
                .core
                .db
                .get()
                .unwrap()
                .execute("UPDATE tasks SET created_at=?1", [crate::now_ts()])
                .unwrap();
        }
        cleanup_once(&state).unwrap();
        let db = state.core.db.get().unwrap();
        let mut statement = db
            .prepare("SELECT task_id FROM tasks ORDER BY task_id")
            .unwrap();
        let retained = statement
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            retained,
            vec!["dispatching", "pending"],
            "age_policy={age_policy}"
        );
    }
}

#[test]
fn cleanup_preserves_pending_conversation_replies_until_delivery_settles() {
    let state = test_state();
    for status in ["pending", "dispatching", "completed"] {
        insert_task_with_kind(&state, status, "run_skill", "succeeded", Some(&json!({})));
        let db = state.core.db.get().unwrap();
        db.execute(
            "INSERT INTO conversation_reply_items(reply_id,task_id,owner_principal_id,instruction_revision,
             execution_epoch,relation,lifecycle_stage,text,content_digest,created_at_ts)
             VALUES (?1,?1,'owner',1,1,'side_reply','settled','fixture',?1,1)", [status],
        ).unwrap();
        db.execute("INSERT INTO conversation_reply_delivery_outbox(reply_id,state,created_at_ts,updated_at_ts)
                    VALUES (?1,?1,1,1)", [status]).unwrap();
    }
    cleanup_once(&state).unwrap();
    let db = state.core.db.get().unwrap();
    let retained: i64 = db
        .query_row("SELECT COUNT(*) FROM tasks", [], |row| row.get(0))
        .unwrap();
    assert_eq!(retained, 2);
    db.execute(
        "UPDATE conversation_reply_delivery_outbox SET state='completed'",
        [],
    )
    .unwrap();
    drop(db);
    cleanup_once(&state).unwrap();
    assert_eq!(
        state
            .core
            .db
            .get()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM tasks", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn cleanup_preserves_scheduled_resume_anchors() {
    let state = test_state();
    insert_task_with_kind(
        &state,
        "thread-anchor",
        "run_skill",
        "succeeded",
        Some(&json!({})),
    );
    insert_due_job(
        &state,
        "scheduled-thread",
        "thread-anchor",
        crate::now_ts_u64() as i64 + 3600,
    );
    cleanup_once(&state).unwrap();
    let db = state.core.db.get().unwrap();
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM tasks WHERE task_id='thread-anchor'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    db.execute("UPDATE scheduled_jobs SET last_thread_task_id=NULL", [])
        .unwrap();
    drop(db);
    cleanup_once(&state).unwrap();
    assert_eq!(
        state
            .core
            .db
            .get()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM tasks", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn cleanup_preserves_child_graph_owners_and_results() {
    let state = test_state();
    for task_id in ["graph-parent", "graph-child", "unreferenced"] {
        insert_task_with_kind(&state, task_id, "run_skill", "succeeded", Some(&json!({})));
    }
    {
        let db = state.core.db.get().unwrap();
        db.execute("INSERT INTO child_task_graphs(parent_task_id,schema_version,status,max_parallel,created_at,updated_at)
                    VALUES ('graph-parent',2,'completed',1,'1','1')", []).unwrap();
        db.execute("INSERT INTO child_task_graph_nodes(parent_task_id,child_task_id,role,required,readiness,
                    permission_profile,merge_policy,owned_paths_json,budget_json,model_policy_json,tool_policy_json,
                    result_contract_json,created_at,updated_at)
                    VALUES ('graph-parent','graph-child','reader',1,'completed','read_only','none','[]','{}','{}','{}','{}','1','1')", []).unwrap();
    }
    cleanup_once(&state).unwrap();
    let db = state.core.db.get().unwrap();
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM tasks", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn scheduled_wakeup_resumes_waiting_thread_without_enqueuing_duplicate_task() {
    let state = test_state();
    let now = crate::now_ts_u64() as i64;
    let task_id = Uuid::new_v4().to_string();
    let job_id = format!("job_{}", Uuid::new_v4().simple());
    insert_task(
        &state,
        &task_id,
        "running",
        Some(&checkpoint_result("ckpt-scheduled-wakeup", now + 3_600)),
    );
    insert_due_job(&state, &job_id, &task_id, now - 1);

    schedule_once(&state).expect("run schedule worker");

    let db = state.core.db.get().expect("get db");
    let task_count: i64 = db
        .query_row("SELECT COUNT(*) FROM tasks", [], |row| row.get(0))
        .expect("count tasks");
    let (next_run_at, last_thread_task_id): (i64, String) = db
        .query_row(
            "SELECT next_run_at, last_thread_task_id
             FROM scheduled_jobs WHERE job_id = ?1",
            rusqlite::params![job_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read scheduled job");
    drop(db);

    assert_eq!(task_count, 1);
    assert!(next_run_at > now);
    assert_eq!(last_thread_task_id, task_id);
    let result = task_result(&state, &task_id);
    assert_eq!(
        result["task_lifecycle"]["resume_input"]["resume_trigger"],
        "scheduled_wakeup"
    );
    assert_eq!(
        result["task_lifecycle"]["control_request"]["trigger"],
        "scheduled_wakeup"
    );
    let due = repo::list_due_paused_checkpoint_tasks_internal(&state, now + 1, 10)
        .expect("list due checkpoints");
    assert_eq!(due.len(), 1);
    assert_eq!(
        due[0].resume_trigger,
        crate::task_lifecycle::ResumeTrigger::ScheduledWakeup
    );
}

#[test]
fn scheduled_wakeup_enqueues_new_thread_after_previous_task_is_terminal() {
    let state = test_state();
    state.seed_test_auth_identity("test-key", "user");
    let now = crate::now_ts_u64() as i64;
    let previous_task_id = Uuid::new_v4().to_string();
    let job_id = format!("job_{}", Uuid::new_v4().simple());
    insert_task(&state, &previous_task_id, "succeeded", Some(&json!({})));
    insert_due_job(&state, &job_id, &previous_task_id, now - 1);

    schedule_once(&state).expect("run schedule worker");

    let db = state.core.db.get().expect("get db");
    let task_count: i64 = db
        .query_row("SELECT COUNT(*) FROM tasks", [], |row| row.get(0))
        .expect("count tasks");
    let next_task_id: String = db
        .query_row(
            "SELECT last_thread_task_id FROM scheduled_jobs WHERE job_id = ?1",
            rusqlite::params![job_id],
            |row| row.get(0),
        )
        .expect("read next thread task");
    let (next_payload_raw, next_principal_id): (String, Option<String>) = db
        .query_row(
            "SELECT payload_json, principal_id FROM tasks WHERE task_id = ?1",
            rusqlite::params![next_task_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read next task payload");
    let scheduled_principal_id: Option<String> = db
        .query_row(
            "SELECT principal_id FROM scheduled_jobs WHERE job_id = ?1",
            rusqlite::params![job_id],
            |row| row.get(0),
        )
        .expect("read scheduled owner principal");
    let run_count: i64 = db
        .query_row("SELECT COUNT(*) FROM scheduled_job_runs", [], |row| {
            row.get(0)
        })
        .expect("count scheduled runs");
    let next_payload: Value =
        serde_json::from_str(&next_payload_raw).expect("parse next task payload");

    assert_eq!(task_count, 2);
    assert_ne!(next_task_id, previous_task_id);
    assert!(scheduled_principal_id.is_some());
    assert_eq!(next_principal_id, scheduled_principal_id);
    assert_eq!(
        next_payload["thread_resume_task_id"],
        previous_task_id.as_str()
    );
    assert_eq!(next_payload["resume_trigger"], "scheduled_wakeup");
    assert_eq!(run_count, 1);
}

#[test]
fn legacy_scheduled_job_revalidates_admin_authority_on_each_wakeup() {
    let state = test_state();
    let admin_key = "rk-scheduled-legacy-admin";
    state.seed_test_auth_identity(admin_key, "admin");

    let mut enabled_payload = json!({"text": "scheduled fixture"});
    stamp_current_admin_policy_for_legacy_scheduled_job(
        &state.core.db.get().unwrap(),
        Some(admin_key),
        &mut enabled_payload,
    )
    .expect("stamp enabled admin");
    assert_eq!(enabled_payload["_agent_execution_policy"]["mode"], "yolo");
    assert_eq!(
        enabled_payload["_agent_execution_policy"]["authority"],
        "authenticated_admin"
    );

    {
        let db = state.core.db.get().expect("get db");
        db.execute(
            "UPDATE auth_keys SET enabled = 0 WHERE user_key = ?1",
            rusqlite::params![admin_key],
        )
        .expect("revoke admin key");
    }
    let mut revoked_payload = json!({"text": "scheduled fixture"});
    stamp_current_admin_policy_for_legacy_scheduled_job(
        &state.core.db.get().unwrap(),
        Some(admin_key),
        &mut revoked_payload,
    )
    .expect("revalidate revoked admin");
    assert!(
        revoked_payload
            .get(crate::task_execution_policy::POLICY_PAYLOAD_FIELD)
            .is_none(),
        "a revoked admin key must not receive an unrestricted policy stamp"
    );
}

#[test]
fn manual_scheduled_run_reuses_request_and_keeps_timer_and_recipient() {
    let state = test_state();
    state.seed_test_auth_identity("test-key", "user");
    state.seed_test_auth_identity("another-key", "user");
    let owner = crate::resolve_auth_identity_by_key(&state, "test-key")
        .unwrap()
        .unwrap();
    let other = crate::resolve_auth_identity_by_key(&state, "another-key")
        .unwrap()
        .unwrap();
    let job = "job_manual";
    let due = crate::now_ts_u64() as i64 + 86_400;
    insert_due_job(&state, job, "old_task", due);
    let key = Uuid::new_v4();
    assert!(matches!(
        trigger_scheduled_run(&state, &other, job, key, false).unwrap(),
        ManualScheduledRun::NotFound
    ));
    let ManualScheduledRun::Queued {
        task_id,
        run_id,
        replayed: false,
    } = trigger_scheduled_run(&state, &owner, job, key, false).unwrap()
    else {
        panic!("run missing")
    };
    let ManualScheduledRun::Queued {
        task_id: replay,
        run_id: replay_run,
        replayed: true,
    } = trigger_scheduled_run(&state, &owner, job, key, false).unwrap()
    else {
        panic!("replay missing")
    };
    assert_eq!((task_id.clone(), run_id), (replay, replay_run));
    assert!(matches!(
        trigger_scheduled_run(&state, &owner, job, Uuid::new_v4(), false).unwrap(),
        ManualScheduledRun::Active
    ));
    let db = state.core.db.get().unwrap();
    use crate::scheduled_run_contract::{list_scheduled_run_history, ScheduleHistoryOwner};
    let history = |who| {
        list_scheduled_run_history(
            &db,
            ScheduleHistoryOwner::Authenticated(who),
            7,
            Some(job),
            10,
        )
        .unwrap()
    };
    assert_ne!(owner.user_id, 42);
    assert_eq!(history(&owner)[0]["task_id"], task_id);
    assert!(history(&other).is_empty());
    let actual: (i64,String,String,i64) = db.query_row("SELECT j.next_run_at, j.last_thread_task_id, t.channel, t.chat_id
        FROM scheduled_jobs j JOIN scheduled_job_runs r ON j.job_id=r.job_id JOIN tasks t ON r.task_id=t.task_id WHERE t.task_id=?1",
        [&task_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
    assert_eq!(actual, (due, "old_task".into(), "ui".into(), 7));
    db.execute(
        "INSERT INTO channel_terminal_delivery_outbox(task_id,state,created_at_ts,updated_at_ts)
        VALUES (?1,'pending',1,1)",
        [&task_id],
    )
    .unwrap();
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM channel_terminal_delivery_outbox WHERE task_id=?1",
            [&task_id],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn due_schedule_coalesces_with_a_manual_run_that_has_not_finished() {
    let state = test_state();
    state.seed_test_auth_identity("test-key", "user");
    let owner = crate::resolve_auth_identity_by_key(&state, "test-key")
        .unwrap()
        .unwrap();
    let job = "manual_then_due";
    let now = crate::now_ts_u64() as i64;
    insert_due_job(&state, job, "previous_thread", now - 1);
    let ManualScheduledRun::Queued { task_id, .. } =
        trigger_scheduled_run(&state, &owner, job, Uuid::new_v4(), false).unwrap()
    else {
        panic!("manual run was not queued");
    };
    schedule_once(&state).unwrap();
    let db = state.core.db.get().unwrap();
    let (count, active, next): (i64, String, i64) = db
        .query_row(
            "SELECT count(*),j.last_thread_task_id,j.next_run_at FROM scheduled_jobs j
         JOIN scheduled_job_runs r ON r.job_id=j.job_id WHERE j.job_id=?1 GROUP BY j.job_id",
            [job],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(count, 1);
    assert_eq!(active, task_id);
    assert!(next > now);
}

#[test]
fn due_schedule_waits_for_queue_capacity_without_advancing_its_timer() {
    let mut state = test_state();
    state.worker.queue_limit = 0;
    state.seed_test_auth_identity("test-key", "user");
    let due = crate::now_ts_u64() as i64 - 1;
    insert_due_job(&state, "scheduled-capacity", "previous-thread", due);
    schedule_once(&state).unwrap();
    {
        let db = state.core.db.get().unwrap();
        let next: i64 = db
            .query_row(
                "SELECT next_run_at FROM scheduled_jobs WHERE job_id='scheduled-capacity'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(next, due);
        let count: i64 = db
            .query_row("SELECT count(*) FROM scheduled_job_runs", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 0);
    }
    state.worker.queue_limit = 1;
    schedule_once(&state).unwrap();
    let db = state.core.db.get().unwrap();
    let count: i64 = db
        .query_row("SELECT count(*) FROM scheduled_job_runs", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn schedule_preview_uses_console_delivery_and_leaves_the_real_clock_intact() {
    let state = test_state();
    state.seed_test_auth_identity("test-key", "user");
    let owner = crate::resolve_auth_identity_by_key(&state, "test-key")
        .unwrap()
        .unwrap();
    let job = "job_console_preview";
    let due = crate::now_ts_u64() as i64 - 15;
    insert_due_job(&state, job, "old_task", due);
    {
        let db = state.core.db.get().unwrap();
        db.execute(
            "UPDATE scheduled_jobs SET channel='wechat', external_user_id='fixture-user',
             external_chat_id='fixture-chat' WHERE job_id=?1",
            [job],
        )
        .unwrap();
    }
    let request_id = Uuid::new_v4();
    let ManualScheduledRun::Queued {
        task_id,
        run_id,
        replayed: false,
    } = trigger_scheduled_run(&state, &owner, job, request_id, true).unwrap()
    else {
        panic!("preview must queue");
    };
    assert!(run_id.starts_with("preview_"));
    let db = state.core.db.get().unwrap();
    let (channel, user, chat, payload): (String, Option<String>, Option<String>, String) =
        db.query_row(
            "SELECT channel,external_user_id,external_chat_id,payload_json FROM tasks WHERE task_id=?1",
            [&task_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(channel, "ui");
    assert_eq!((user, chat), (None, None));
    let payload: Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(payload["schedule_preview"], true);
    assert_eq!(payload["thread_resume"], false);
    assert_eq!(payload["thread_ref"], format!("scheduled_preview:{run_id}"));
    assert!(payload.get("thread_resume_task_id").is_none());
    assert_eq!(
        active_scheduled_run(&db, job).unwrap(),
        Some((task_id.clone(), true))
    );
    drop(db);
    schedule_once(&state).unwrap();
    let db = state.core.db.get().unwrap();
    let next: i64 = db
        .query_row(
            "SELECT next_run_at FROM scheduled_jobs WHERE job_id=?1",
            [job],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(next, due);
}
