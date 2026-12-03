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
