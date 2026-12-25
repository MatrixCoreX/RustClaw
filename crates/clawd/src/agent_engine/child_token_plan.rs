//! Plan grants before reserving parent funds or creating durable child tasks.
use super::{child_shares, ChildTaskSpec};
use crate::task_budget_contract::model_admission::first_turn_reserve;
use serde_json::{json, Value};

fn grants(available: u64, requests: &[(u64, u64)]) -> Option<Vec<u64>> {
    let mut spare = available;
    for &(ceiling, minimum) in requests {
        if ceiling < minimum {
            return None;
        }
        spare = spare.checked_sub(minimum)?;
    }
    let mut result = child_shares(spare, requests.iter().map(|(cap, min)| cap - min));
    for (share, (_, minimum)) in result.iter_mut().zip(requests) {
        *share += minimum;
    }
    Some(result)
}

pub(super) fn prepare(
    specs: &mut [ChildTaskSpec],
    available: u64,
    args: &Value,
) -> Result<(), Vec<Value>> {
    let requests: Vec<_> = specs
        .iter()
        .map(|spec| {
            let objective = spec.scope["objective"].as_str().map_or(0, str::len);
            let context = match &spec.scope["context_slice"] {
                Value::Null => 0,
                Value::String(s) => s.len(),
                v => v.to_string().len(),
            };
            (
                spec.budget.max_tokens,
                first_turn_reserve(objective.saturating_add(context) as u64),
            )
        })
        .collect();
    let Some(shares) = grants(available, &requests) else {
        let mut issues = Vec::new();
        for (i, &(cap, minimum)) in requests.iter().enumerate() {
            if cap >= minimum {
                continue;
            }
            let path = if args
                .get("children")
                .and_then(|c| c.get(i))
                .and_then(|c| c.get("budget"))
                .is_some()
            {
                format!("/children/{i}/budget/max_tokens")
            } else {
                "/budget/max_tokens".to_string()
            };
            issues.push(
                json!({"path":path,"child_index":i,"reason":"below_first_turn_reserve",
                "requested_tokens":cap,"minimum_tokens":minimum}),
            );
            if issues.len() == 16 {
                break;
            }
        }
        if issues.is_empty() {
            let minimum = requests.iter().fold(0u64, |n, (_, m)| n.saturating_add(*m));
            issues.push(json!({"path":"/children","reason":"parent_token_shortfall",
                "minimum_tokens":minimum,"available_tokens":available}));
        }
        return Err(issues);
    };
    // The sum is already funded. The common allocator can still reject other dimensions.
    for ((spec, share), (_, minimum)) in specs.iter_mut().zip(shares).zip(requests) {
        spec.budget.max_tokens = share;
        spec.scope["first_turn_reserve_tokens"] = json!(minimum);
    }
    Ok(())
}

#[cfg(test)]
#[path = "child_token_plan_tests.rs"]
mod tests;
