use super::{BTreeSet, LoopState, Value};

// A planner hint about evidence availability only. The parent still has to
// establish that the reported values follow from the supplied evidence.
pub(super) fn reviewable_count(
    state: &LoopState,
    parent_id: &str,
    projection: &str,
) -> Option<usize> {
    let event = state.task_observations.last()?;
    if parent_id.is_empty()
        || event["schema_version"] != 2
        || event["owner_layer"] != "subagent_runtime"
        || event["action"] != "subagent_child_task_merge_reused"
        || event["status"] != "ready"
        || event["parent_task_id"] != parent_id
    {
        return None;
    }
    let handoff = event.get("model_observation")?;
    // Never advertise coverage after lossy projection (including nested cuts).
    if handoff["schema_version"] != 1
        || handoff["observation_kind"] != "subagent_structured_results"
        || handoff["instruction_authority"] != "none"
        || handoff["parent_task_id"] != parent_id
        || handoff["status"] != "completed"
        || !handoff["unfinished"].as_array()?.is_empty()
        || handoff.to_string() != projection
    {
        return None;
    }
    let ids = event["child_task_ids"].as_array()?;
    let results = handoff["results"].as_array()?;
    if ids.is_empty()
        || ids.len() != results.len()
        || handoff["preserve_completed"] != event["child_task_ids"]
    {
        return None;
    }
    let mut seen = BTreeSet::new();
    for (expected, child) in ids.iter().zip(results) {
        let id = expected.as_str()?;
        if id.is_empty()
            || !seen.insert(id)
            || child["child_task_id"] != id
            || child["status"] != "succeeded"
            || child["permission_profile"] != "read_only"
            || child["budget_consumed"]["tool_calls"].as_u64()? == 0
            || child["result"].as_object()?.is_empty()
        {
            return None;
        }
        let reference = format!("task:{id}:result_json");
        if !child["evidence_refs"]
            .as_array()?
            .iter()
            .any(|r| r.as_str() == Some(reference.as_str()))
        {
            return None;
        }
    }
    Some(results.len())
}
