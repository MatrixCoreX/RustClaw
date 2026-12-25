use super::initial_plan_for_round;

#[test]
fn seeded_direct_plan_is_used_on_the_first_restored_round() {
    let plan = crate::PlanResult {
        goal: "checkpoint replay".to_string(),
        missing_slots: Vec::new(),
        needs_confirmation: false,
        output_contract: None,
        steps: Vec::new(),
        planner_notes: String::new(),
        plan_kind: crate::PlanKind::Single,
        raw_plan_text: "{}".to_string(),
    };

    assert!(initial_plan_for_round(4, 4, Some(&plan)).is_some());
    assert!(initial_plan_for_round(5, 4, Some(&plan)).is_none());
    assert!(initial_plan_for_round(4, 4, None).is_none());
}

#[tokio::test]
async fn first_input_binding_is_observed_before_planning_without_accepting_a_later_revision() {
    let state = crate::AppState::test_default_with_fixture_provider().with_seeded_db_schema();
    let task = crate::ClaimedTask {
        task_id: uuid::Uuid::new_v4().to_string(),
        user_id: 1,
        chat_id: 1,
        user_key: None,
        channel: "ui".into(),
        kind: "ask".into(),
        claim_attempt: 1,
        external_user_id: None,
        external_chat_id: None,
        payload_json: serde_json::json!({"conversation_input_id":uuid::Uuid::new_v4().to_string()})
            .to_string(),
    };
    let mut runtime = super::LoopState::new();
    let mut text = String::new();
    let start = async {
        super::await_initial_binding(&state, &task).await;
        super::restore_applied_conversation_inputs(&state, &task, &mut text, &mut runtime);
    };
    let bind = async {
        tokio::task::yield_now().await;
        state.core.db.get().unwrap().execute(
            "INSERT INTO conversation_input_scopes (owner_principal_id,agent_id,channel,channel_account_id,
             conversation_id,focus_task_id,instruction_revision,execution_epoch,created_at_ts,updated_at_ts)
             VALUES ('owner','agent','ui','account','conversation',?1,1,1,1,1)",[&task.task_id]).unwrap();
        crate::conversation_input_event_transport::notify(&state);
    };
    tokio::join!(start, bind);
    assert_eq!(
        (
            runtime.conversation_input_revision,
            runtime.conversation_execution_epoch
        ),
        (1, 1)
    );
    assert!(
        !super::claim_conversation_terminal_boundary(&state, &task, &super::LoopState::new())
            .unwrap()
    );
    state
        .core
        .db
        .get()
        .unwrap()
        .execute(
            "UPDATE conversation_input_scopes SET instruction_revision=2 WHERE focus_task_id=?1",
            [&task.task_id],
        )
        .unwrap();
    assert!(!super::claim_conversation_terminal_boundary(&state, &task, &runtime).unwrap());
}
