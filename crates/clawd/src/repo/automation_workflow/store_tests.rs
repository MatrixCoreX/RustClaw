use super::*;

fn fixture() -> (AppState, AuthIdentity, AuthIdentity) {
    let mut state = AppState::test_default_with_fixture_provider()
        .with_prompt_layers_installed()
        .with_real_skill_registry();
    state.worker.queue_limit = 10;
    {
        let db = state.core.db.get().unwrap();
        db.execute_batch(crate::INIT_SQL).unwrap();
        crate::db_init::ensure_schedule_schema(&db).unwrap();
        crate::db_init::ensure_memory_schema(&db).unwrap();
        crate::db_init::ensure_channel_schema(&db).unwrap();
        crate::db_init::ensure_task_lease_schema(&db).unwrap();
        crate::repo::auth::ensure_key_auth_schema(&db).unwrap();
        crate::repo::ensure_principal_ownership_schema(&db).unwrap();
        ensure_schema(&db).unwrap();
    }
    let actor = || {
        let key = crate::repo::auth::create_auth_key(&state, "user").unwrap();
        crate::repo::auth::resolve_auth_identity_by_key(&state, &key)
            .unwrap()
            .unwrap()
    };
    let first = actor();
    let second = actor();
    (state, first, second)
}

fn definition() -> Definition {
    serde_json::from_value(json!({
        "name":"Video search",
        "steps":[
            {"id":"find","name":"Find videos","capability":"artifact.search","args":{"kind":"video"}},
            {"id":"list","name":"Find matching files","capability":"artifact.search",
                "bindings":[{"from_step":"find","arg":"query","pointer":"/data/output/data/query"}]}
        ]
    })).unwrap()
}

fn id(value: &Value) -> Uuid {
    Uuid::parse_str(value["id"].as_str().unwrap()).unwrap()
}

fn terminal(state: &AppState, task: &str, status: &str, result: Value) {
    state
        .core
        .db
        .get()
        .unwrap()
        .execute(
            "UPDATE tasks SET status=?2,result_json=?3 WHERE task_id=?1",
            params![task, status, result.to_string()],
        )
        .unwrap();
}

#[test]
fn runs_pin_the_definition_and_retry_only_the_failed_step() {
    let (state, owner, other) = fixture();
    let saved = save(&state, &owner, None, 0, definition()).unwrap();
    let workflow_id = id(&saved);
    let request = Uuid::new_v4();
    let run = start(&state, &owner, workflow_id, request).unwrap();
    assert_eq!(
        id(&run),
        id(&start(&state, &owner, workflow_id, request).unwrap())
    );
    assert!(start(&state, &other, workflow_id, Uuid::new_v4()).is_err());
    assert!(retry(&state, &other, id(&run), Uuid::new_v4()).is_err());

    let first = run["steps"][0]["task_id"].as_str().unwrap();
    let mut edited = definition();
    edited.steps.truncate(1);
    save(&state, &owner, Some(workflow_id), 1, edited).unwrap();
    terminal(
        &state,
        first,
        "succeeded",
        json!({
            "task_journal":{"trace":{"capability_results":[{"data":{"output":{"data":{"query":"camping"}}}}]}}
        }),
    );
    tick(&state).unwrap();
    let active = runs(&state, &owner.principal_id, workflow_id).unwrap();
    let second = active["items"][0]["steps"][1]["task_id"].as_str().unwrap();
    let db = state.core.db.get().unwrap();
    let payload: String = db
        .query_row(
            "SELECT payload_json FROM tasks WHERE task_id=?1",
            [second],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&payload).unwrap()["args"]["query"],
        "camping"
    );
    drop(db);
    terminal(&state, second, "failed", json!({}));
    tick(&state).unwrap();
    let failure = runs(&state, &owner.principal_id, workflow_id).unwrap();
    assert_eq!(failure["items"][0]["can_retry"], true);
    let retry_id = Uuid::new_v4();
    let retried = retry(&state, &owner, id(&run), retry_id).unwrap();
    let task = retried["steps"][1]["task_id"].as_str().unwrap();
    assert_ne!(task, second);
    assert_eq!(retried["steps"][0]["task_id"], first);
    assert_eq!(
        retry(&state, &owner, id(&run), retry_id).unwrap()["steps"][1]["task_id"],
        task
    );
    terminal(&state, task, "succeeded", json!({}));
    tick(&state).unwrap();
    let finished = runs(&state, &owner.principal_id, workflow_id).unwrap();
    assert_eq!(finished["items"][0]["status"], "succeeded");
    assert_eq!(finished["items"][0]["revision"], 1);
}

#[test]
fn recurring_run_does_not_overlap_and_stops_when_the_binding_is_revoked() {
    let (state, owner, _) = fixture();
    let mut scheduled = definition();
    scheduled.interval_minutes = Some(5);
    let saved = save(&state, &owner, None, 0, scheduled).unwrap();
    let id = id(&saved).to_string();
    let make_due = || {
        state
            .core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE saved_workflows SET next_run_at=1 WHERE id=?1",
                [&id],
            )
            .unwrap();
    };
    make_due();
    tick(&state).unwrap();
    make_due();
    tick(&state).unwrap();
    let db = state.core.db.get().unwrap();
    let count: i64 = db
        .query_row("SELECT count(*) FROM saved_workflow_runs", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 1);
    db.execute(
        "UPDATE auth_keys SET enabled=0 WHERE user_key=?1",
        [&owner.user_key],
    )
    .unwrap();
    drop(db);
    make_due();
    tick(&state).unwrap();
    assert!(list(&state, &owner.principal_id).unwrap()["items"][0]["next_run_at"].is_null());
}

#[test]
fn active_step_uses_task_lifecycle_and_resumes_without_replaying_completed_steps() {
    let (state, owner, other) = fixture();
    let saved = save(&state, &owner, None, 0, definition()).unwrap();
    let workflow = id(&saved);
    let run = start(&state, &owner, workflow, Uuid::new_v4()).unwrap();
    let child = run["steps"][0]["task_id"].as_str().unwrap();
    let load = || runs(&state, &owner.principal_id, workflow).unwrap()["items"][0].clone();

    for (lifecycle, reason) in [
        ("needs_user", "confirmation_required"),
        ("waiting", "resource_admission_wait"),
        ("background", "provider_blocker_wait_background"),
    ] {
        terminal(
            &state,
            child,
            "running",
            json!({"task_lifecycle": {
                "state": lifecycle,
                "resume_reason": reason,
                "checkpoint_id": "internal-checkpoint"
            }}),
        );
        assert_eq!(tick(&state).unwrap(), RECONCILE_INTERVAL);
        let paused = load();
        assert_eq!(paused["status"], "running");
        assert_eq!(paused["steps"][0]["lifecycle"]["state"], lifecycle);
        assert_eq!(paused["steps"][0]["lifecycle"]["resume_reason"], reason);
        assert!(paused["steps"][0]["lifecycle"]
            .get("checkpoint_id")
            .is_none());
        assert!(paused["steps"][1]["task_id"].is_null());
        assert_eq!(
            start(&state, &owner, workflow, Uuid::new_v4())
                .unwrap_err()
                .to_string(),
            "workflow_already_running"
        );
    }
    assert!(runs(&state, &other.principal_id, workflow).is_err());

    terminal(
        &state,
        child,
        "succeeded",
        json!({"task_journal":{"trace":{"capability_results":[
            {"data":{"output":{"data":{"query":"camping"}}}}
        ]}}}),
    );
    tick(&state).unwrap();
    let resumed = load();
    let next = resumed["steps"][1]["task_id"].as_str().unwrap();
    assert_eq!(resumed["steps"][0]["task_id"], child);
    assert_eq!(resumed["steps"][0]["status"], "succeeded");
    assert_eq!(resumed["steps"][1]["lifecycle"]["state"], "queued");
    tick(&state).unwrap();
    assert_eq!(load()["steps"][1]["task_id"], next);
    // A cancellation request can persist while its execution is still stopping.
    terminal(
        &state,
        next,
        "canceled",
        json!({"task_lifecycle":{"state":"cancel_requested"}}),
    );
    tick(&state).unwrap();
    let stopping = load();
    assert_eq!(stopping["status"], "running");
    assert_eq!(
        stopping["steps"][1]["lifecycle"]["state"],
        "cancel_requested"
    );
    assert!(start(&state, &owner, workflow, Uuid::new_v4()).is_err());

    terminal(
        &state,
        next,
        "canceled",
        json!({"task_lifecycle":{"state":"cancelled"}}),
    );
    tick(&state).unwrap();
    let stopped = load();
    assert_eq!(stopped["error_code"], "workflow_step_canceled");
    assert_eq!(stopped["can_retry"], false);
}

#[tokio::test]
async fn workflow_definition_commits_before_wakeup_and_due_work_reconciles() {
    let (state, owner, _) = fixture();
    let mut spec = definition();
    spec.interval_minutes = Some(10);
    let saved = save(&state, &owner, None, 0, spec).unwrap();
    tokio::time::timeout(
        Duration::from_millis(100),
        state.worker.supervision.saved_workflow_wakeup.notified(),
    )
    .await
    .unwrap();
    let workflow = id(&saved);
    let db = state.core.db.get().unwrap();
    db.execute(
        "UPDATE saved_workflows SET next_run_at=1 WHERE id=?1",
        [workflow.to_string()],
    )
    .unwrap();
    drop(db);
    assert_eq!(tick(&state).unwrap(), RECONCILE_INTERVAL);
    assert_eq!(
        runs(&state, &owner.principal_id, workflow).unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn a_full_queue_does_not_hold_up_workflows_that_only_need_to_settle() {
    let (mut state, owner, _) = fixture();
    let continuing = id(&save(&state, &owner, None, 0, definition()).unwrap());
    let mut single = definition();
    single.steps.truncate(1);
    let finishing = id(&save(&state, &owner, None, 0, single).unwrap());
    let first = start(&state, &owner, continuing, Uuid::new_v4()).unwrap();
    let last = start(&state, &owner, finishing, Uuid::new_v4()).unwrap();
    let first_task = first["steps"][0]["task_id"].as_str().unwrap();
    let last_task = last["steps"][0]["task_id"].as_str().unwrap();
    terminal(
        &state,
        first_task,
        "succeeded",
        json!({"task_journal":{"trace":{"capability_results":[
            {"data":{"output":{"data":{"query":"camping"}}}}
        ]}}}),
    );
    terminal(&state, last_task, "succeeded", json!({}));
    state.worker.queue_limit = 0;

    assert_eq!(tick(&state).unwrap(), BUSY_RETRY_INTERVAL);
    let waiting = runs(&state, &owner.principal_id, continuing).unwrap();
    assert_eq!(waiting["items"][0]["status"], "running");
    assert!(waiting["items"][0]["steps"][1]["task_id"].is_null());
    assert_eq!(
        runs(&state, &owner.principal_id, finishing).unwrap()["items"][0]["status"],
        "succeeded"
    );

    state.worker.queue_limit = 10;
    tick(&state).unwrap();
    let queued = runs(&state, &owner.principal_id, continuing).unwrap();
    assert_eq!(queued["items"][0]["steps"][1]["status"], "queued");
}

#[path = "graph_tests.rs"]
mod graph_tests;
