use std::collections::HashSet;

use claw_core::skill_registry::{PlannerCapabilityEffect, PlannerCapabilityMapping};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{AgentAction, AppState};

mod graph;
pub(crate) mod store;

pub(crate) const MAX_WORKFLOW_BYTES: usize = 64 * 1024;
const MAX_STEPS: usize = 12;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Definition {
    #[serde(
        default = "graph::legacy_version",
        skip_serializing_if = "graph::legacy"
    )]
    version: u8,
    pub(crate) name: String,
    pub(crate) interval_minutes: Option<u32>,
    pub(crate) steps: Vec<Step>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Step {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) capability: String,
    #[serde(default)]
    args: Map<String, Value>,
    #[serde(default)]
    bindings: Vec<Binding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    depends_on: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    when: Option<graph::Condition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    join: Option<graph::Join>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    arg: String,
    from_step: String,
    pointer: String,
}

#[derive(Debug)]
pub(crate) struct WorkflowError(pub(crate) &'static str);

pub(crate) fn validate_shape(definition: &Definition) -> Result<(), WorkflowError> {
    let limit = match definition.version {
        1 => MAX_STEPS,
        2 => graph::MAX_NODES,
        _ => return Err(WorkflowError("workflow_definition_invalid")),
    };
    if !valid_name(&definition.name)
        || !(1..=limit).contains(&definition.steps.len())
        || definition
            .interval_minutes
            .is_some_and(|minutes| !(1..=1440).contains(&minutes))
        || serde_json::to_vec(definition).map_or(true, |bytes| bytes.len() > MAX_WORKFLOW_BYTES)
    {
        return Err(WorkflowError("workflow_definition_invalid"));
    }
    let mut prior = HashSet::new();
    for step in &definition.steps {
        let mut inputs = HashSet::new();
        if (definition.version == 1
            && (step.depends_on.is_some() || step.when.is_some() || step.join.is_some()))
            || !valid_token(&step.id, 40)
            || !valid_name(&step.name)
            || !valid_token(&step.capability, 128)
            || prior.contains(step.id.as_str())
            || step.args.len() + step.bindings.len() > 32
            || step.args.iter().any(|(name, _)| !valid_argument(name))
            || crate::skill_output_artifact::sensitivity_aware_json_model_view(&Value::Object(
                step.args.clone(),
            ))
            .1
            || step.bindings.iter().any(|binding| {
                !valid_argument(&binding.arg)
                    || step.args.contains_key(&binding.arg)
                    || !inputs.insert(binding.arg.as_str())
                    || (definition.version == 1 && !prior.contains(binding.from_step.as_str()))
                    || !(binding.pointer.starts_with("/data/")
                        || binding.pointer.starts_with("/artifacts/"))
                    || binding.pointer.len() > 256
            })
        {
            return Err(WorkflowError("workflow_step_invalid"));
        }
        prior.insert(step.id.as_str());
    }
    if definition.version == 2 {
        graph::order(definition)?;
    }
    Ok(())
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.chars().count() <= 100 && !name.chars().any(char::is_control)
}

fn valid_token(value: &str, maximum: usize) -> bool {
    !value.is_empty()
        && value.len() <= maximum
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-' | b'.')
        })
}

fn valid_argument(name: &str) -> bool {
    valid_token(name, 80)
        && !name.starts_with('_')
        && !matches!(name, "action" | "command" | "program" | "script")
}

pub(crate) fn validate_capabilities(
    state: &AppState,
    definition: &Definition,
) -> Result<(), WorkflowError> {
    for step in &definition.steps {
        let mut args = step.args.clone();
        for binding in &step.bindings {
            // Resolution selects the registry route. Types are verified by the
            // normal task admission after the referenced value is available.
            args.insert(binding.arg.clone(), Value::Null);
        }
        resolve_step(state, step, Value::Object(args))?;
    }
    Ok(())
}

pub(crate) fn step_arguments(
    step: &Step,
    mut prior: impl FnMut(&str) -> Result<Value, WorkflowError>,
) -> Result<Value, WorkflowError> {
    let mut args = step.args.clone();
    for binding in &step.bindings {
        let value = prior(&binding.from_step)?;
        let value = value
            .pointer(&binding.pointer)
            .filter(|value| !value.is_null())
            .ok_or(WorkflowError("workflow_step_input_missing"))?;
        args.insert(binding.arg.clone(), value.clone());
    }
    let result = Value::Object(args);
    if serde_json::to_vec(&result).map_or(true, |bytes| bytes.len() > MAX_WORKFLOW_BYTES) {
        return Err(WorkflowError("workflow_step_input_too_large"));
    }
    Ok(result)
}

pub(crate) struct ResolvedStep {
    pub(crate) skill: String,
    pub(crate) args: Value,
    pub(crate) retry_safe: bool,
    parallel_safe: bool,
}

pub(crate) fn resolve_step(
    state: &AppState,
    step: &Step,
    args: Value,
) -> Result<ResolvedStep, WorkflowError> {
    let (action, record) =
        crate::capability_resolver::resolve_capability_action_with_record_for_state(
            state,
            &step.capability,
            args,
        );
    let capability = record
        .canonical_capability_ref
        .as_deref()
        .filter(|canonical| *canonical == step.capability)
        .ok_or(WorkflowError("workflow_capability_unavailable"))?;
    let (skill, args) = match action {
        Some(AgentAction::CallSkill { skill, args }) if record.source == "registry" => {
            (skill, args)
        }
        Some(AgentAction::CallTool { tool, args }) if record.source == "registry" => (tool, args),
        _ => return Err(WorkflowError("workflow_capability_unavailable")),
    };
    let manifest = state
        .skill_manifest(&skill)
        .ok_or(WorkflowError("workflow_capability_unavailable"))?;
    let mapping = manifest
        .planner_capabilities
        .iter()
        .find(|mapping| mapping.name == capability)
        .ok_or(WorkflowError("workflow_capability_unavailable"))?;
    if !workflow_supported(mapping) {
        return Err(WorkflowError("workflow_capability_unsupported"));
    }
    let retry_safe = mapping.idempotent == Some(true)
        && !matches!(mapping.effect, Some(PlannerCapabilityEffect::External))
        && mapping.external_publish != Some(true);
    Ok(ResolvedStep {
        skill,
        args,
        retry_safe,
        parallel_safe: retry_safe
            && matches!(
                mapping.effect,
                Some(PlannerCapabilityEffect::Observe | PlannerCapabilityEffect::Validate)
            ),
    })
}

fn workflow_supported(mapping: &PlannerCapabilityMapping) -> bool {
    mapping
        .action
        .as_deref()
        .is_some_and(|action| !action.is_empty())
        && mapping.effect.is_some()
        && mapping.required_companions.is_empty()
        && mapping.current_request_evidence.is_empty()
        && mapping.privilege_escalation != Some(true)
        && mapping.package_install != Some(true)
        && mapping
            .required
            .iter()
            .chain(&mapping.optional)
            .flat_map(|field| field.split(['|', '+']))
            .all(|field| !matches!(field.trim(), "command" | "program" | "script"))
}

#[cfg(test)]
#[path = "automation_workflow_tests.rs"]
mod tests;
