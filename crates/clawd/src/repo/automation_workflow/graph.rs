use super::*;

// Four read-only slots per wave, at most eight full waves of metadata.
// No node stores a second copy of an output. The definition and resolved
// arguments retain the 64 KiB limits even for the largest graph.
pub(super) const MAX_WIDTH: usize = 4;
pub(super) const MAX_NODES: usize = 8 * MAX_WIDTH;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Join {
    AllSuccess,
    AllSettled,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Condition {
    pub(super) from_step: String,
    pub(super) pointer: String,
    pub(super) equals: Value,
}

pub(super) fn legacy_version() -> u8 {
    1
}
pub(super) fn legacy(v: &u8) -> bool {
    *v == 1
}

fn output_pointer(s: &str) -> bool {
    (s.starts_with("/data/") || s.starts_with("/artifacts/"))
        && s.len() <= 256
        && !s.chars().any(char::is_control)
        && s.split('~')
            .skip(1)
            .all(|part| part.starts_with('0') || part.starts_with('1'))
}

pub(super) fn dependencies(def: &Definition, step: &Step) -> Result<Vec<usize>, WorkflowError> {
    let invalid = WorkflowError("workflow_step_invalid");
    let refs = step
        .depends_on
        .as_ref()
        .ok_or(WorkflowError("workflow_step_invalid"))?;
    let unique: HashSet<_> = refs.iter().collect();
    if unique.len() != refs.len()
        || refs.len() >= def.steps.len()
        || step
            .bindings
            .iter()
            .any(|b| !unique.contains(&b.from_step) || !output_pointer(&b.pointer))
        || step.when.as_ref().is_some_and(|c| {
            !unique.contains(&c.from_step)
                || !output_pointer(&c.pointer)
                || !(c.equals.is_string() || c.equals.is_number() || c.equals.is_boolean())
                || crate::skill_output_artifact::sensitivity_aware_json_model_view(&c.equals).1
        })
    {
        return Err(invalid);
    }
    refs.iter()
        .map(|id| {
            def.steps
                .iter()
                .position(|s| s.id == *id)
                .ok_or(WorkflowError("workflow_step_invalid"))
        })
        .collect()
}

pub(super) fn order(def: &Definition) -> Result<Vec<(usize, Vec<usize>)>, WorkflowError> {
    let mut pending = def
        .steps
        .iter()
        .enumerate()
        .map(|(i, s)| Ok((i, dependencies(def, s)?)))
        .collect::<Result<Vec<_>, WorkflowError>>()?;
    let mut ordered = Vec::with_capacity(pending.len());
    let mut ready = vec![false; pending.len()];
    while !pending.is_empty() {
        let pos = pending
            .iter()
            .position(|(_, refs)| refs.iter().all(|&i| ready[i]))
            .ok_or(WorkflowError("workflow_step_invalid"))?;
        let node = pending.remove(pos);
        ready[node.0] = true;
        ordered.push(node);
    }
    Ok(ordered)
}
