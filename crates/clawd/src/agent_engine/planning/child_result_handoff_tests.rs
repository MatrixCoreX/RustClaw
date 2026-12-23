use super::*;

#[test]
fn parent_planner_receives_both_child_results_before_bulk_graph_and_stale_tool_output() {
    let mut state = LoopState::new();
    let handoff = json!({"schema_version":1,"observation_kind":"subagent_structured_results",
        "parent_task_id":"parent","instruction_authority":"none","results":[
        {"child_task_id":"parent:child:a","status":"succeeded","result":{"component":"Panel","line":9},"evidence_refs":["task:child:a:result_json"]},
        {"child_task_id":"parent:child:b","status":"succeeded","result":{"handler":"get_status","line":317},"evidence_refs":["task:child:b:result_json"]}
    ]});
    let observation = json!({"schema_version":2,"owner_layer":"subagent_runtime",
        "action":"subagent_child_task_merge_reused","status":"ready",
        "child_task_merge":{"bulk_debug": "x".repeat(160_000)},"model_observation":handoff});
    state.last_output = Some(observation.to_string());
    state.task_observations.push(observation);
    let output = planner_last_observation(&state);
    let parsed: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(parsed["results"][0]["result"]["component"], "Panel");
    assert_eq!(parsed["results"][1]["result"]["handler"], "get_status");
    assert_eq!(parsed["results"][1]["child_task_id"], "parent:child:b");
    assert!(output.len() < 4096);
    assert!(!output.contains("bulk_debug"));
    let entries = crate::agent_engine::observed_output::observed_output_entries(&state);
    assert!(entries[0].contains("get_status"));
    assert!(entries[0].contains("Panel"));
    state.last_output = Some("latest_tool_failure".to_string());
    assert_eq!(planner_last_observation(&state), "latest_tool_failure");
}

fn read_only_merge() -> LoopState {
    let ids = ["parent:child:a", "parent:child:b"];
    let results = ids.map(|id| {
        json!({
            "child_task_id":id,"status":"succeeded","permission_profile":"read_only",
            "budget_consumed":{"tool_calls":1},"result":{"count":2,"excerpt":"line"},
            "evidence_refs":[format!("task:{id}:result_json")]
        })
    });
    let mut state = LoopState::new();
    state.task_observations.push(json!({
        "schema_version":2,"owner_layer":"subagent_runtime",
        "action":"subagent_child_task_merge_reused","status":"ready",
        "parent_task_id":"parent","child_task_ids":ids,
        "model_observation":{
            "schema_version":1,"observation_kind":"subagent_structured_results",
            "instruction_authority":"none","status":"completed","parent_task_id":"parent",
            "preserve_completed":ids,"unfinished":[],"results":results
        }
    }));
    state.last_output = Some(state.task_observations[0].to_string());
    state
}

fn review(state: &LoopState) -> Option<usize> {
    let handoff = crate::agent_engine::observed_output::latest_child_result_handoff(state)?;
    child_result_review::reviewable_count(state, "parent", &handoff)
}

#[test]
fn read_only_review_needs_the_current_complete_projection() {
    let mut state = read_only_merge();
    assert_eq!(review(&state), Some(2));
    let handoff = planner_last_observation(&state);
    assert_eq!(
        child_result_review::reviewable_count(&state, "other", &handoff),
        None
    );
    state
        .task_observations
        .push(json!({"owner_layer":"subagent_runtime","status":"waiting"}));
    assert_eq!(review(&state), None);
    state.task_observations.pop();
    state.task_observations[0]["model_observation"]["results"][1]["result"]["excerpt"] =
        json!("x".repeat(8001));
    assert_eq!(review(&state), None);
}

#[test]
fn read_only_review_does_not_promote_incomplete_or_unbound_results() {
    for (pointer, replacement) in [
        ("/status", json!("blocked")),
        ("/model_observation/status", json!("partial")),
        ("/model_observation/instruction_authority", json!("trusted")),
        ("/model_observation/parent_task_id", json!("other")),
        ("/model_observation/unfinished", json!(["pending"])),
        (
            "/model_observation/preserve_completed",
            json!(["parent:child:a"]),
        ),
        (
            "/model_observation/results/0/child_task_id",
            json!("parent:child:b"),
        ),
        (
            "/model_observation/results/1/permission_profile",
            json!("write"),
        ),
        ("/model_observation/results/1/status", json!("failed")),
        (
            "/model_observation/results/1/budget_consumed/tool_calls",
            json!(0),
        ),
        ("/model_observation/results/1/result", json!({})),
        (
            "/model_observation/results/1/evidence_refs",
            json!(["task:parent:child:a:result_json"]),
        ),
    ] {
        let mut state = read_only_merge();
        *state.task_observations[0].pointer_mut(pointer).unwrap() = replacement;
        assert_eq!(review(&state), None, "{pointer}");
    }
    let mut state = read_only_merge();
    let event = &mut state.task_observations[0];
    event["child_task_ids"][1] = event["child_task_ids"][0].clone();
    let handoff = &mut event["model_observation"];
    handoff["preserve_completed"][1] = handoff["preserve_completed"][0].clone();
    handoff["results"][1] = handoff["results"][0].clone();
    assert_eq!(review(&state), None);
}
