use super::*;
use agent_sdk::{Failure, StateStore};
#[tokio::test]
async fn service_checks_lost_claim_before_planning_and_preserves_cancellation_token() {
    let state = AppState::test_default_with_fixture_provider();
    let task = ClaimedTask {
        claim_attempt: 1,
        task_id: "lost-lease".into(),
        user_id: 1,
        chat_id: 1,
        user_key: None,
        channel: "ui".into(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".into(),
        payload_json: "{}".into(),
    };
    let db = state.core.db.get().unwrap();
    db.execute_batch(crate::INIT_SQL).unwrap();
    crate::db_init::ensure_task_lease_schema(&db).unwrap();
    drop(db);
    let mut policy = load_agent_loop_guard_policy(&state);
    let budget =
        crate::task_budget_contract::load_task_budget_policy(&state.skill_rt.workspace_root);
    let mut host = ServiceRound {
        state: &state,
        task: &task,
        goal: "test",
        user_text: "test",
        policy: &mut policy,
        task_budget_policy: &budget,
        agent_run_context: None,
        initial_plan: None,
    };
    let mut snapshot = LoopState::new();
    assert_eq!(
        host.check(&snapshot),
        Err(Failure::Canceled(
            crate::agent_engine::TASK_CANCELED_ERR.to_owned()
        ))
    );
    assert!(matches!(
        agent_sdk::run_round(&mut host, &mut snapshot).await,
        Err(Failure::Canceled(_))
    ));
    assert_eq!(snapshot.tool_calls_total, 0);
    assert!(snapshot.round_traces.is_empty());
}
