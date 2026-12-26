use super::*;

fn diamond() -> Definition {
    serde_json::from_value(json!({"version":2,"name":"diamond","steps":[
        {"id":"a","name":"A","capability":"artifact.search","depends_on":[]},
        {"id":"b","name":"B","capability":"artifact.search","depends_on":["a"]},
        {"id":"c","name":"C","capability":"artifact.search","depends_on":["a"]},
        {"id":"d","name":"D","capability":"artifact.search","depends_on":["b","c"]}
    ]}))
    .unwrap()
}
fn fetch(state: &AppState, owner: &AuthIdentity, workflow: Uuid) -> Value {
    runs(state, &owner.principal_id, workflow).unwrap()["items"][0].clone()
}
fn task(run: &Value, idx: usize) -> &str {
    run["steps"][idx]["task_id"].as_str().unwrap()
}
fn count(state: &AppState) -> usize {
    state
        .core
        .db
        .get()
        .unwrap()
        .query_row("SELECT count(*) FROM saved_workflow_attempts", [], |r| {
            r.get(0)
        })
        .unwrap()
}
fn complete(state: &AppState, run: &Value, idx: usize) {
    terminal(
        state,
        task(run, idx),
        "succeeded",
        json!({"task_journal":{"trace":{"capability_results":[{"data":{"value":4}}]}}}),
    );
}
#[test]
fn graph_version_rejects_cycles_unknown_edges_duplicates_and_implicit_references() {
    let mut graph = diamond();
    graph.steps.reverse();
    validate_shape(&graph).unwrap();
    for (key, value) in [
        ("/version", json!(3)),
        ("/version", json!(1)),
        ("/steps/3/depends_on", json!(["d"])),
        ("/steps/3/depends_on", json!(["absent"])),
        ("/steps/0/depends_on", json!(["b", "b"])),
        ("/steps/3/id", json!("c")),
        (
            "/steps/1/bindings",
            json!([{"arg":"query","from_step":"b","pointer":"/data/value"}]),
        ),
        (
            "/steps/2/when",
            json!({"from_step":"a","pointer":"/private/secret","equals":0}),
        ),
        (
            "/steps/2/when",
            json!({"from_step":"a","pointer":"/data/value","equals":{"query":1}}),
        ),
    ] {
        let mut raw = serde_json::to_value(&graph).unwrap();
        let (prefix, name) = key.rsplit_once('/').unwrap();
        raw.pointer_mut(prefix).unwrap()[name] = value;
        if let Ok(d) = serde_json::from_value::<Definition>(raw) {
            assert!(validate_shape(&d).is_err(), "{key}");
        }
    }
    let mut many = diamond();
    for i in 0..29 {
        let mut root = many.steps[0].clone();
        root.id = format!("n{i}");
        many.steps.push(root);
        assert_eq!(validate_shape(&many).is_ok(), many.steps.len() <= 32);
    }
    let mut old = definition();
    for i in 0..11 {
        let mut root = old.steps[0].clone();
        root.id = format!("n{i}");
        old.steps.push(root);
    }
    assert!(validate_shape(&old).is_err());
}
#[test]
fn graph_parallel_join_is_atomic_across_ticks_restart_and_retries() {
    let (state, owner, other) = fixture();
    let workflow = id(&save(&state, &owner, None, 0, diamond()).unwrap());
    let request = Uuid::new_v4();
    let run = start(&state, &owner, workflow, request).unwrap();
    assert_eq!(count(&state), 1);
    save(&state, &owner, Some(workflow), 1, definition()).unwrap();
    complete(&state, &run, 0);
    std::thread::scope(|s| {
        for _ in 0..3 {
            s.spawn(|| tick(&state).unwrap());
        }
    });
    let pair = fetch(&state, &owner, workflow);
    assert_eq!(pair["revision"], 1);
    assert_eq!(count(&state), 3);
    assert_ne!(task(&pair, 1), task(&pair, 2));
    assert!(pair["steps"][3]["task_id"].is_null());
    terminal(&state, task(&pair, 2), "failed", json!({}));
    tick(&state).unwrap();
    assert_eq!(fetch(&state, &owner, workflow)["status"], "running");
    complete(&state, &pair, 1);
    ensure_schema(&state.core.db.get().unwrap()).unwrap();
    tick(&state).unwrap();
    assert_eq!(fetch(&state, &owner, workflow)["can_retry"], true);
    let key = Uuid::new_v4();
    assert!(retry(&state, &other, id(&run), key).is_err());
    let replay = retry(&state, &owner, id(&run), key).unwrap();
    assert_ne!(task(&pair, 2), task(&replay, 2));
    assert_eq!(task(&pair, 1), task(&replay, 1));
    retry(&state, &owner, id(&run), key).unwrap();
    assert_eq!(count(&state), 4);
    complete(&state, &replay, 2);
    std::thread::scope(|s| {
        for _ in 0..3 {
            s.spawn(|| tick(&state).unwrap());
        }
    });
    assert_eq!(count(&state), 5);
    let join = start(&state, &owner, workflow, request).unwrap();
    complete(&state, &join, 3);
    tick(&state).unwrap();
    assert_eq!(fetch(&state, &owner, workflow)["status"], "succeeded");
}
#[test]
fn graph_skips_conditions_without_replaying_writes_or_inventing_input() {
    for (join, expected) in [("all_success", "skipped"), ("all_settled", "queued")] {
        let (state, owner, _) = fixture();
        let mut raw = serde_json::to_value(diamond()).unwrap();
        raw["steps"][1]["when"] = json!({"from_step":"a","pointer":"/data/value","equals":5});
        raw["steps"][2]["when"] = json!({"from_step":"a","pointer":"/data/value","equals":4});
        raw["steps"][3]["join"] = json!(join);
        let workflow = id(&save(
            &state,
            &owner,
            None,
            0,
            serde_json::from_value(raw).unwrap(),
        )
        .unwrap());
        let run = start(&state, &owner, workflow, Uuid::new_v4()).unwrap();
        complete(&state, &run, 0);
        tick(&state).unwrap();
        let pair = fetch(&state, &owner, workflow);
        assert_eq!(pair["steps"][1]["status"], "skipped");
        assert!(pair["steps"][1]["task_id"].is_null());
        complete(&state, &pair, 2);
        tick(&state).unwrap();
        let done = fetch(&state, &owner, workflow);
        assert_eq!(done["steps"][3]["status"], expected);
        assert_eq!(
            done["status"],
            if expected == "skipped" {
                "succeeded"
            } else {
                "running"
            }
        );
    }
}
#[test]
fn graph_queue_pressure_rollback_cancellation_and_actor_revocation_block_dispatch() {
    let (mut state, owner, _) = fixture();
    let workflow = id(&save(&state, &owner, None, 0, diamond()).unwrap());
    let request = Uuid::new_v4();
    state.worker.queue_limit = 0;
    assert_eq!(
        start(&state, &owner, workflow, request)
            .unwrap_err()
            .to_string(),
        "workflow_queue_full"
    );
    assert_eq!(count(&state), 0);
    state.worker.queue_limit = 1;
    let run = start(&state, &owner, workflow, request).unwrap();
    complete(&state, &run, 0);
    state.worker.queue_limit = 0;
    tick(&state).unwrap();
    assert_eq!(count(&state), 1);
    state.worker.queue_limit = 1;
    tick(&state).unwrap();
    let pair = fetch(&state, &owner, workflow);
    assert_eq!(count(&state), 2);
    terminal(
        &state,
        task(&pair, 1),
        "canceled",
        json!({"task_lifecycle":{"state":"cancel_requested"}}),
    );
    tick(&state).unwrap();
    assert_eq!(fetch(&state, &owner, workflow)["status"], "running");
    assert_eq!(count(&state), 2);
    terminal(&state, task(&pair, 1), "canceled", json!({}));
    tick(&state).unwrap();
    let canceled = fetch(&state, &owner, workflow);
    assert_eq!(canceled["can_retry"], false);
    assert_eq!(canceled["error_code"], "workflow_step_canceled");
    let next = start(&state, &owner, workflow, Uuid::new_v4()).unwrap();
    complete(&state, &next, 0);
    state
        .core
        .db
        .get()
        .unwrap()
        .execute(
            "UPDATE auth_keys SET enabled=0 WHERE user_key=?1",
            [&owner.user_key],
        )
        .unwrap();
    tick(&state).unwrap();
    assert_eq!(count(&state), 3);
    assert_eq!(
        fetch(&state, &owner, workflow)["error_code"],
        "workflow_actor_unavailable"
    );
}

#[test]
fn graph_transaction_rolls_back_node_claim_and_enqueue_on_failure() {
    let (state, owner, _) = fixture();
    let workflow = id(&save(&state, &owner, None, 0, diamond()).unwrap());
    let run = start(&state, &owner, workflow, Uuid::new_v4()).unwrap();
    complete(&state, &run, 0);
    let mut db = state.core.db.get().unwrap();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    advance(&state, &tx, &id(&run).to_string(), &owner.principal_id).unwrap();
    assert_eq!(
        tx.query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, usize>(0))
            .unwrap(),
        3
    );
    drop(tx);
    drop(db);
    assert_eq!(count(&state), 1);
    tick(&state).unwrap();
    assert_eq!(count(&state), 3);
}

#[test]
fn graph_parallel_requires_the_same_read_policy_as_the_agent() {
    use crate::agent_engine::action_batch_contract::mapping_is_parallel_read;
    let base =
        json!({"name":"fixture.lookup","action":"lookup","effect":"observe","idempotent":true});
    let allowed = |v| mapping_is_parallel_read(&serde_json::from_value(v).unwrap());
    assert!(allowed(base.clone()));
    for (field, value) in [
        ("idempotent", json!(false)),
        ("effect", json!("validate")),
        ("filesystem_write", json!(true)),
        ("external_publish", json!(true)),
        ("subprocess", json!(true)),
        ("privilege_escalation", json!(true)),
        ("package_install", json!(true)),
        ("async_adapter_kind", json!("remote")),
        ("execution_mode", json!("async_required")),
    ] {
        let mut mapping = base.clone();
        mapping[field] = value;
        assert!(!allowed(mapping), "{field}");
    }
}
