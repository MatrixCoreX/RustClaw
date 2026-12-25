use super::*;
#[test]
fn adaptive_parallelism_never_exceeds_the_requested_ceiling() {
    use ResourcePressureState::*;
    for n in 1..32 {
        assert_eq!(parallelism(n, Normal, false), n);
        assert_eq!(parallelism(n, Compact, false), n.div_ceil(2));
        assert_eq!(parallelism(n, Critical, false), 1);
        assert_eq!(parallelism(n, Constrained, false), 1);
        assert_eq!(parallelism(n, Normal, true), 1);
    }
}

#[test]
fn capacity_only_charges_children_with_explicit_deadlines_for_time() {
    let mut budget = crate::task_budget_contract::BudgetUnits::default();
    assert_eq!(capacity(3, 0, &budget).len(), 2);
    budget.tool_calls = 3;
    budget.model_turns = 3;
    budget.elapsed_ms = 1999;
    assert!(capacity(3, 1, &budget).is_empty());
    assert_eq!(capacity(3, 2, &budget)[0]["unit"], "elapsed_ms");
}
