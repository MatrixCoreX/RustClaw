use super::*;

#[test]
fn queue_refusals_distinguish_batch_size_from_occupancy_and_release_budgets() {
    for (limit, occupied, signal, recovery) in [
        (
            1,
            false,
            SUBAGENT_STOP_SIGNAL_BATCH_TOO_LARGE,
            "replan_arguments",
        ),
        (2, true, SUBAGENT_STOP_SIGNAL_QUEUE_FULL, "retry_later"),
        (0, false, SUBAGENT_STOP_SIGNAL_QUEUE_FULL, "stop"),
    ] {
        let mut state = persistent_test_state();
        state.worker.queue_limit = limit;
        let task = crate::ClaimedTask {
            claim_attempt: 0,
            task_id: "queue-contract-parent".into(),
            user_id: 42,
            chat_id: 7,
            user_key: Some("test-key".into()),
            channel: "ui".into(),
            external_user_id: Some("ui-user".into()),
            external_chat_id: Some("ui-chat".into()),
            kind: "ask".into(),
            payload_json: json!({"text":"parent task"}).to_string(),
        };
        insert_running_parent_task(&state, &task);
        if occupied {
            state.seed_ask_task_row("other-pending-task", 13, 11, "{}");
        }
        let mut loop_state = LoopState::new();
        install_test_task_budget(&mut loop_state);
        let children = ["one", "two"].map(|id| {
            json!({
                "node_id":id, "role":"review",
                "objective":format!("machine_child_objective:{id}"),
                "context_refs":["README.md"], "allowed_capabilities":["filesystem.read_text_range"]
            })
        });
        let args =
            json!({"action":"bounded_parallel_readonly","max_parallel":1,"children":children});
        let outcome = record_durable_readonly_child_task_from_args(
            &state,
            &task,
            &mut loop_state,
            1,
            1,
            &args,
            &SubagentRuntimeConfig::default(),
        );
        assert_eq!(outcome, Err(signal));
        let refusal = loop_state.task_observations.last().unwrap();
        assert_eq!(refusal["error_code"], signal);
        assert_eq!(refusal["side_effect_applied"], false);
        assert_eq!(refusal["repeat_identical_request"], false);
        assert_eq!(refusal["retryable"], limit > 0);
        assert_eq!(refusal["recovery_action"], recovery);
        if limit == 1 {
            assert_eq!(refusal["field_issues"][0]["maxItems"], 1);
            assert_eq!(refusal["field_issues"][0]["actual"], 2);
        } else {
            assert_eq!(refusal["field_issues"], json!([]));
        }
        let slice = loop_state.task_budget_slice.as_ref().unwrap();
        assert_eq!(slice.allocations.len(), 2);
        assert_eq!(
            slice.active_reserved_units(),
            crate::task_budget_contract::BudgetUnits::default()
        );
        let db = state.core.db.get().unwrap();
        let count: usize = db
            .query_row(
                "SELECT COUNT(*) FROM tasks WHERE status='queued'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, usize::from(occupied));
        assert!(
            crate::repo::child_task_graph::graph_snapshot(&db, &task.task_id)
                .unwrap()
                .is_none()
        );
    }
}
