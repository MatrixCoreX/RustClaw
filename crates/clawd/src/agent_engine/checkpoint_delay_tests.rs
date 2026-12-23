use super::*;
use crate::task_budget_contract::{BudgetHardCeilings, TaskBudgetProfile};
use claw_core::adaptive_limits::{LimitClass, LimitHit, LIMIT_HIT_SCHEMA_VERSION};

#[test]
fn checkpoint_delay_only_shortens_progressful_yields() {
    let mut slice = TaskBudgetSlice::new(
        TaskBudgetProfile::FastRead,
        120_000,
        BudgetHardCeilings::default(),
    );
    let delay = |s: &TaskBudgetSlice| retry_seconds("task_budget_slice_exhausted", 0, Some(s));
    assert_eq!(delay(&slice), 60);
    slice.last_decision = BudgetDecision::CheckpointRequeue;
    assert_eq!(delay(&slice), 60);
    slice.progress.completed_plan_nodes = 2;
    assert_eq!(delay(&slice), 1);
    slice.last_limit_hit = Some(LimitHit {
        schema_version: LIMIT_HIT_SCHEMA_VERSION,
        class: LimitClass::TaskResource,
        owner: "task_budget_manager".into(),
        unit: LimitUnit::Calls,
        configured_value: 2,
        observed_value: 2,
        reason_code: "administrator_model_turn_budget_exhausted".into(),
        terminal: false,
        recovery: LimitRecovery::CheckpointRequeue,
    });
    assert_eq!(delay(&slice), 1);
    assert_eq!(
        retry_seconds("resource_admission_wait", 1, Some(&slice)),
        15
    );
    assert_eq!(
        retry_seconds("resource_admission_wait", 2, Some(&slice)),
        30
    );
    assert_eq!(
        retry_seconds("external_provider_blocked", 0, Some(&slice)),
        60
    );
    slice.continuation_index = 1;
    assert_eq!(delay(&slice), 2);
    slice.continuation_index = u32::MAX;
    assert_eq!(delay(&slice), 60);
    slice.continuation_index = 0;
    slice.progress.stagnation_count = 1;
    assert_eq!(delay(&slice), 60);
    slice.progress.stagnation_count = 0;
    slice.last_limit_hit.as_mut().unwrap().unit = LimitUnit::Tokens;
    assert_eq!(delay(&slice), 60);
    slice.last_limit_hit = None;
    slice.last_decision = BudgetDecision::NeedsUser;
    assert_eq!(delay(&slice), 60);
}
