use super::{ChildTaskPermissionProfile, ChildTaskSpec};
use claw_core::host_resources::ResourcePressureState;
use serde_json::{json, Value};

/// Limit only new graphs. Existing claims, permissions and budget settlement are unchanged.
pub(super) fn parallelism(
    requested: usize,
    pressure: ResourcePressureState,
    cooling: bool,
) -> usize {
    use ResourcePressureState::*;
    if cooling {
        return requested.min(1);
    }
    match pressure {
        Critical | Constrained => requested.min(1),
        Compact => requested.div_ceil(2),
        Normal => requested,
    }
}

/// Explicitly named nodes may be independent reviews of the same evidence.
/// Never silently merge results or handle a write as a redundant read.
pub(super) fn duplicate_reads(specs: &[ChildTaskSpec], args: &Value) -> Vec<Value> {
    let mut issues = Vec::new();
    let Some(children) = args.get("children").and_then(Value::as_array) else {
        return issues;
    };
    for (index, child) in children.iter().enumerate() {
        if child.get("node_id").is_some()
            || !specs
                .get(index)
                .is_some_and(|s| s.permission_profile == ChildTaskPermissionProfile::ReadOnly)
        {
            continue;
        }
        if let Some(previous) = children[..index].iter().position(|v| v == child) {
            issues.push(
                json!({"path":format!("/children/{index}"), "duplicate_of":previous,
                "reason":"duplicate_read_only_node","independent_reviews_require_node_id":true}),
            );
            if issues.len() >= 16 {
                break;
            }
        }
    }
    issues
}

pub(super) fn capacity(
    count: u64,
    timed: u64,
    units: &crate::task_budget_contract::BudgetUnits,
) -> Vec<Value> {
    [("model_turns",count,units.model_turns),("tool_calls",count,units.tool_calls),
     ("elapsed_ms",timed.saturating_mul(1000),units.elapsed_ms)]
    .into_iter().filter(|(_,need,available)|need>available).map(|(unit,need,available)|
        json!({"path":"/children","reason":"child_capacity_shortfall","unit":unit,"minimum":need,"available":available}))
    .collect()
}

#[cfg(test)]
#[path = "child_admission_tests.rs"]
mod tests;
