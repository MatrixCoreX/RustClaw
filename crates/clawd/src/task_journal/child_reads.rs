//! Only expose values already returned by a read-only child. Use the original
//! envelope before journal excerpts are shortened. No paths are opened here.
use super::{json, TaskJournal, Value};
use claw_core::capability_result::CapabilityResultStatus;

pub(super) fn snapshot(
    j: &TaskJournal,
    task: &crate::ClaimedTask,
    result: &Value,
) -> Option<Value> {
    if j.task_id.as_deref() != Some(task.task_id.as_str()) || j.capability_results.is_empty() {
        return None;
    }
    let fields: Value =
        serde_json::from_str(result.get("text")?.as_str().filter(|s| s.len() <= 8192)?).ok()?;
    let fields = fields.as_object()?;
    let payload: Value = serde_json::from_str(&task.payload_json).ok()?;
    let contract = payload.get("child_task_contract")?;
    let parent = contract["parent_task_id"]
        .as_str()
        .filter(|p| !p.is_empty())?;
    if contract["permission_profile"] != "read_only"
        || contract["child_task_id"] != task.task_id
        || fields.len() > 32
        || j.capability_results.len() > 32
    {
        return None;
    }
    let mut found = Vec::new();
    for envelope in &j.capability_results {
        let p = &envelope.provenance;
        if envelope.status != CapabilityResultStatus::Ok
            || envelope.effect.as_deref() != Some("observe")
            || p["task_id"] != task.task_id
            || p["host_workspace_primitive"] != true
            || p["source"] != "runtime_step"
            || envelope.validate().is_err()
        {
            continue;
        }
        let step = p["step_id"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 128)?;
        let mut steps = j.step_results.iter().filter(|s| s.step_id == step);
        if !steps
            .next()
            .is_some_and(|s| matches!(s.status, crate::executor::StepExecutionStatus::Ok))
            || steps.next().is_some()
        {
            continue;
        }
        let extra = &envelope.data["extra"];
        if extra["binary"] != false
            || extra["line_safety"]["excerpt_truncated"] != false
            || extra["line_safety"]["truncated_lines"] != 0
            || extra["line_safety"]["compacted_lines"] != 0
        {
            continue;
        }
        let path = extra["resolved_path"].as_str()?.trim();
        let arg = p["continuation_args"]["path"].as_str()?;
        let digest = extra["sha256"].as_str()?;
        if path.is_empty()
            || path.len() > 512
            || arg.is_empty()
            || digest.len() != 64
            || !digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            continue;
        }
        let Some((path_key, _)) = fields
            .iter()
            .find(|(_, v)| v.as_str().is_some_and(|x| x == path || x == arg))
        else {
            continue;
        };
        let excerpt = extra["excerpt"].as_str()?;
        if excerpt.len() > 65536 || extra["excerpt_bytes"].as_u64() != Some(excerpt.len() as u64) {
            continue;
        }
        let matches = matching_fields(excerpt, extra["start_line"].as_u64()?, fields);
        if matches.is_empty() {
            continue;
        }
        found
            .push(json!({"step_id": step,"path_field":path_key,"sha256":digest,"matches":matches}));
        if found.len() == 4 {
            break;
        }
    }
    let observation = json!({"schema_version":1,"instruction_authority":"none","task_id":task.task_id,
        "parent_task_id":parent,"scope":"observed_read_snapshot","reads":found});
    (!found.is_empty() && observation.to_string().len() <= 3072).then_some(observation)
}

// Lexical corroboration, never a verdict about semantic scope, freshness or
// completeness. Omit ambiguous fields and never include neighboring raw lines.
fn matching_fields(
    excerpt: &str,
    start: u64,
    fields: &serde_json::Map<String, Value>,
) -> Vec<Value> {
    let mut matches = std::collections::BTreeMap::new();
    let mut section = None;
    for (offset, line) in excerpt.lines().take(1024).enumerate() {
        let Some((num, body)) = line.split_once('|') else {
            return vec![];
        };
        let number = start.saturating_add(offset as u64);
        if num.trim().parse::<u64>().ok() != Some(number) {
            return vec![];
        }
        let raw = body.trim();
        if raw.starts_with('[') {
            section = raw
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .filter(|s| {
                    s.len() <= 80
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                });
        }
        let Some((field, rhs)) = raw.split_once(['=', ':']) else {
            continue;
        };
        let key = field.trim();
        let key = key
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(key);
        if key.is_empty()
            || key.len() > 64
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        {
            continue;
        }
        let Some(expected) = fields.get(key) else {
            continue;
        };
        let value = serde_json::from_str::<Value>(rhs.trim().trim_end_matches(',')).ok();
        let hit = value
            .as_ref()
            .filter(|v| (v.is_string() || v.is_boolean() || v.is_number()) && *v == expected)
            .map(|_| json!({"field":key,"line":number,"section":section}));
        matches
            .entry(key)
            .and_modify(|slot| *slot = None)
            .or_insert(hit);
    }
    matches.into_values().flatten().take(8).collect()
}

#[cfg(test)]
#[path = "child_reads_tests.rs"]
mod tests;
