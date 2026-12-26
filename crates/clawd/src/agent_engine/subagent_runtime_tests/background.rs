use super::*;
use crate::agent_engine::subagent_runtime::subagent_runtime_persistent as runtime;
use serde_json::json;

fn start() -> (AppState, crate::ClaimedTask, LoopState, String) {
    let state = persistent_test_state();
    let task = crate::ClaimedTask {
        claim_attempt: 1,
        task_id: "background-parent".into(),
        user_id: 42,
        chat_id: 7,
        user_key: Some("test-key".into()),
        channel: "ui".into(),
        external_user_id: Some("ui-user".into()),
        external_chat_id: Some("ui-chat".into()),
        kind: "ask".into(),
        payload_json: json!({"text":"review"}).to_string(),
    };
    insert_running_parent_task(&state, &task);
    let mut snapshot = LoopState::new();
    install_test_task_budget(&mut snapshot);
    let args = json!({"action":"inline_readonly","role":"review","objective":"machine_child_objective:background",
      "context_refs":["README.md"],"allowed_capabilities":["filesystem.read_text_range"],
      "required":true,"wait_policy":{"mode":"background","join_wait_ms":100}});
    assert_eq!(
        record_durable_readonly_child_task_from_args(
            &state,
            &task,
            &mut snapshot,
            1,
            1,
            &args,
            &SubagentRuntimeConfig::default()
        )
        .unwrap(),
        None
    );
    assert!(snapshot.task_checkpoint.is_none());
    let obs = snapshot.task_observations.last().unwrap();
    assert_eq!(obs["status"], "background");
    assert_eq!(obs["wait_policy"]["join_wait_expires_child"], false);
    let child = obs["child_task_ids"][0].as_str().unwrap().to_string();
    (state, task, snapshot, child)
}
#[test]
fn background_reconnect_waits_and_merges_one_late_result() {
    let (state, mut task, mut snapshot, id) = start();
    snapshot.history_compact.push("independent".into());
    assert!(runtime::defer_until_join(&state, &task, &mut snapshot));
    assert_eq!(
        snapshot.task_lifecycle.as_ref().unwrap()["child_task_ids"][0],
        id
    );
    assert_eq!(
        snapshot.task_checkpoint.as_ref().unwrap()["boundary_context"]["agent_loop_resume_state"]
            ["history_compact"][0],
        "independent"
    );
    let mut restored = LoopState::new();
    task.claim_attempt += 1;
    assert_eq!(
        resume_child_graph_before_planner(&state, &task, &mut restored).unwrap(),
        Some("waiting")
    );
    assert_eq!(child_task_row(&state, &id).0, "queued");
    {
        let db = state.core.db.get().unwrap();
        let result = json!({"child_task_result":{"schema_version":2,"parent_task_id":task.task_id,
            "child_task_id":id,"role":"reviewer","required":true,"status":"succeeded","result_status":"ok",
            "structured_result":{"count":1},"findings":{},"finding_refs":[],"evidence_refs":[]}});
        db.execute(
            "UPDATE tasks SET status='succeeded',result_json=?2 WHERE task_id=?1",
            rusqlite::params![id, result.to_string()],
        )
        .unwrap();
        crate::repo::child_task_graph::record_child_graph_terminal(
            &db,
            &task.task_id,
            &id,
            "succeeded",
            "2099-01-01T00:00:00Z",
        )
        .unwrap();
    }
    assert_eq!(
        resume_child_graph_before_planner(&state, &task, &mut restored).unwrap(),
        Some("ready")
    );
    assert_eq!(
        resume_child_graph_before_planner(&state, &task, &mut restored).unwrap(),
        None
    );
    assert_eq!(
        restored
            .task_observations
            .iter()
            .filter(|o| o["action"] == "subagent_child_task_merge_reused")
            .count(),
        1
    );
}
#[test]
fn background_cancel_propagates_and_does_not_requeue_a_child() {
    let (state, task, _, id) = start();
    {
        let db = state.core.db.get().unwrap();
        for _ in 0..2 {
            crate::repo::child_task_graph::terminate_parent_graph_children(
                &state,
                &db,
                &task.task_id,
                "canceled",
                "2099-01-01T00:00:00Z",
            )
            .unwrap();
        }
    }
    assert_eq!(child_task_row(&state, &id).0, "canceled");
}
