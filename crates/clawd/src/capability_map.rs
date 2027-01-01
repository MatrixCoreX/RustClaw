use std::collections::{BTreeMap, BTreeSet};

use crate::{skill_availability, AppState, ClaimedTask};
use claw_core::skill_registry::{
    PlannerCapabilityKind, PlannerCapabilityMapping, SkillRegistryEntry,
};
use serde_json::Value;

#[path = "capability_map_loader_contract.rs"]
pub(crate) mod loader_contract;

const UNGROUPED_CAPABILITY_TOKEN: &str = "ungrouped";
const NATIVE_GROUP_DESCRIPTION_CHAR_BUDGET: usize = 2_048;
const NATIVE_GROUP_TOOL_NAME_CHAR_BUDGET: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlannerNativeCapabilityGroup {
    pub(crate) skill_name: String,
    pub(crate) tool_name: String,
    pub(crate) description: String,
    pub(crate) capability_names: Vec<String>,
    pub(crate) capability_argument_schemas: BTreeMap<String, Value>,
    pub(crate) capability_descriptions: BTreeMap<String, String>,
}

fn registry_group_token(entry: &SkillRegistryEntry) -> Option<String> {
    entry
        .group
        .as_deref()
        .map(str::trim)
        .filter(|group| !group.is_empty())
        .map(str::to_ascii_lowercase)
}

fn classify_skill(state: &AppState, skill: &str) -> String {
    state
        .get_skills_registry()
        .and_then(|registry| registry.get(skill).and_then(registry_group_token))
        .unwrap_or_else(|| UNGROUPED_CAPABILITY_TOKEN.to_string())
}

fn planner_capability_hint(mapping: &PlannerCapabilityMapping) -> String {
    let mut parts = Vec::new();
    if !mapping.required_companions.is_empty() {
        parts.push(format!(
            "required_companions={}",
            mapping.required_companions.join("|")
        ));
    }
    if let Some(action) = mapping.action.as_deref() {
        parts.push(format!("action={action}"));
    }
    if let Some(description) = mapping.description.as_deref() {
        parts.push(format!("purpose={}", compact_leaf_description(description)));
    }
    if !mapping.semantic_tags.is_empty() {
        parts.push(format!(
            "semantic_tags={}",
            mapping
                .semantic_tags
                .iter()
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
                .join("|")
        ));
    }
    if let Some(effect) = mapping.effect {
        parts.push(format!("effect={}", effect.as_token()));
    }
    if !mapping.required.is_empty() {
        parts.push(format!("required={}", mapping.required.join("|")));
    }
    if !mapping.optional.is_empty() {
        parts.push(format!("optional={}", mapping.optional.join("|")));
    }
    if !mapping.current_request_evidence.is_empty() {
        parts.push(format!(
            "current_request_evidence={}",
            mapping.current_request_evidence.join("|")
        ));
    }
    if let Some(risk_level) = mapping.risk_level {
        parts.push(format!("risk={}", risk_level_token(risk_level)));
    }
    if let Some(auto_invocable) = mapping.auto_invocable {
        parts.push(format!("auto_invocable={auto_invocable}"));
    }
    if let Some(requires_confirmation) = mapping.requires_confirmation {
        parts.push(format!("requires_confirmation={requires_confirmation}"));
    }
    if mapping.preferred {
        parts.push("preferred=true".to_string());
    }
    if let Some(once_per_task) = mapping.once_per_task {
        parts.push(format!("once_per_task={once_per_task}"));
    }
    if let Some(dedup_scope) = mapping.dedup_scope {
        parts.push(format!("dedup_scope={}", dedup_scope.as_token()));
    }
    if !mapping.dedup_fields.is_empty() {
        parts.push(format!("dedup_fields={}", mapping.dedup_fields.join("|")));
    }
    if let Some(idempotent) = mapping.idempotent {
        parts.push(format!("idempotent={idempotent}"));
    }
    if let Some(execution_mode) = mapping.execution_mode {
        parts.push(format!("execution_mode={}", execution_mode.as_token()));
    }
    if let Some(timeout_seconds) = mapping.timeout_seconds {
        parts.push(format!("timeout_seconds={timeout_seconds}"));
    }
    if let Some(async_adapter_kind) = mapping.async_adapter_kind.as_deref() {
        parts.push(format!("async_adapter_kind={async_adapter_kind}"));
    }
    if let Some(isolation_profile) = mapping.isolation_profile {
        parts.push(format!(
            "isolation_profile={}",
            isolation_profile.as_token()
        ));
    }
    if let Some(network_access) = mapping.network_access {
        parts.push(format!("network_access={network_access}"));
    }
    if let Some(filesystem_write) = mapping.filesystem_write {
        parts.push(format!("filesystem_write={filesystem_write}"));
    }
    if let Some(external_publish) = mapping.external_publish {
        parts.push(format!("external_publish={external_publish}"));
    }
    if let Some(credential_access) = mapping.credential_access {
        parts.push(format!("credential_access={credential_access}"));
    }
    if let Some(credential_scope) = mapping.credential_scope {
        parts.push(format!("credential_scope={}", credential_scope.as_token()));
    }
    if let Some(subprocess) = mapping.subprocess {
        parts.push(format!("subprocess={subprocess}"));
    }
    if let Some(package_install) = mapping.package_install {
        parts.push(format!("package_install={package_install}"));
    }
    if let Some(privilege_escalation) = mapping.privilege_escalation {
        parts.push(format!("privilege_escalation={privilege_escalation}"));
    }
    if let Some(reconciliation_capability) = mapping.reconciliation_capability.as_deref() {
        parts.push(format!(
            "reconciliation_capability={reconciliation_capability}"
        ));
    }
    if let Some(final_answer_shape) = mapping.final_answer_shape.as_deref() {
        parts.push(format!("final_answer_shape={final_answer_shape}"));
    }
    if parts.is_empty() {
        mapping.name.clone()
    } else {
        format!("{}({})", mapping.name, parts.join(","))
    }
}

fn planner_capability_leaf_description(mapping: &PlannerCapabilityMapping) -> String {
    let mut parts = vec![format!("capability={}", mapping.name)];
    if let Some(description) = mapping.description.as_deref() {
        parts.push(format!("purpose={}", compact_leaf_description(description)));
    }
    if !mapping.semantic_tags.is_empty() {
        parts.push(format!(
            "semantic_tags={}",
            mapping
                .semantic_tags
                .iter()
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
                .join("|")
        ));
    }
    if let Some(effect) = mapping.effect {
        parts.push(format!("effect={}", effect.as_token()));
    }
    if !mapping.current_request_evidence.is_empty() {
        parts.push(format!(
            "current_request_evidence={}",
            mapping.current_request_evidence.join("|")
        ));
    }
    if mapping.preferred {
        parts.push("preferred=true".to_string());
    }
    parts.join("; ")
}

fn compact_leaf_description(description: &str) -> String {
    description.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn risk_level_token(risk_level: claw_core::skill_registry::SkillRiskLevel) -> &'static str {
    match risk_level {
        claw_core::skill_registry::SkillRiskLevel::Unknown => "unknown",
        claw_core::skill_registry::SkillRiskLevel::Low => "low",
        claw_core::skill_registry::SkillRiskLevel::Medium => "medium",
        claw_core::skill_registry::SkillRiskLevel::High => "high",
    }
}

fn skill_permission_profile_hint(entry: &SkillRegistryEntry) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(risk_level) = entry.risk_level {
        parts.push(format!("risk={}", risk_level_token(risk_level)));
    }
    if let Some(requires_confirmation) = entry.requires_confirmation {
        parts.push(format!("requires_confirmation={requires_confirmation}"));
    }
    if let Some(side_effect) = entry.side_effect {
        parts.push(format!("side_effect={side_effect}"));
    }
    if let Some(auto_invocable) = entry.auto_invocable {
        parts.push(format!("auto_invocable={auto_invocable}"));
    }
    if let Some(once_per_task) = entry.once_per_task {
        parts.push(format!("once_per_task={once_per_task}"));
    }
    if let Some(dedup_scope) = entry.dedup_scope {
        parts.push(format!("dedup_scope={}", dedup_scope.as_token()));
    }
    if let Some(idempotent) = entry.idempotent {
        parts.push(format!("idempotent={idempotent}"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(","))
    }
}

#[cfg(test)]
#[path = "capability_map_tests.rs"]
mod tests;

#[cfg(test)]
pub(crate) fn build_compact_capability_map_for_task(
    state: &AppState,
    task: &ClaimedTask,
) -> String {
    build_capability_map_for_task_with_detail(state, task, false)
}

pub(crate) fn build_scoped_compact_capability_map_for_task(
    state: &AppState,
    task: &ClaimedTask,
    loaded_skills: &BTreeSet<String>,
    loaded_mcp_capabilities: &BTreeSet<String>,
) -> String {
    build_capability_map_for_task_with_scope(
        state,
        task,
        false,
        Some(loaded_skills),
        loaded_mcp_capabilities,
    )
}

#[cfg(test)]
pub(crate) fn planner_callable_capability_names_for_task(
    state: &AppState,
    task: &ClaimedTask,
) -> Vec<String> {
    planner_callable_capability_names_for_task_with_mcp(state, task, &BTreeSet::new())
}

// Omit declared writes when the effective sandbox already forbids them.
// This projection never grants execution. Dispatch still evaluates the complete
// action including arguments, credentials, approvals and current host policy.
fn planner_mapping_visible(
    policy: crate::task_execution_policy::TaskExecutionPolicy,
    mapping: &PlannerCapabilityMapping,
) -> bool {
    policy
        .sandbox_denial(crate::runtime::policy::SandboxRequirements {
            mutates: mapping.effect
                == Some(claw_core::skill_registry::PlannerCapabilityEffect::Mutate),
            ..Default::default()
        })
        .is_none()
}

pub(crate) fn planner_callable_capability_names_for_task_with_mcp(
    state: &AppState,
    task: &ClaimedTask,
    loaded_mcp_capabilities: &BTreeSet<String>,
) -> Vec<String> {
    let execution_policy = crate::task_execution_policy::effective_policy_for_task(state, task);
    let access = crate::skills::TaskToolAccess::resolve(state, Some(task));
    let mut names = BTreeSet::new();
    if let Some(registry) = state.get_skills_registry() {
        for skill in state.planner_available_skills_for_task(task) {
            names.extend(
                registry
                    .planner_exposed_capabilities(&skill)
                    .into_iter()
                    .filter(|mapping| {
                        planner_mapping_visible(execution_policy, mapping)
                            && access.allows(&skill, Some(&mapping.name))
                    })
                    .map(|mapping| mapping.name.clone()),
            );
        }
    }
    names.extend(
        planner_mcp_tools_for_task(state, task, loaded_mcp_capabilities)
            .into_iter()
            .map(|tool| tool.capability),
    );
    if let Some(allowed) = child_allowed_capabilities(state, task) {
        names.retain(|name| allowed.contains(name));
    }
    names.into_iter().collect()
}

/// Resolve once for each catalog snapshot. A previously loaded descriptor
/// carries no authority across task, principal, or policy changes.
pub(crate) struct TaskMcpScope<'a> {
    access: crate::skills::TaskToolAccess<'a>,
    child: Option<BTreeSet<String>>,
}

impl<'a> TaskMcpScope<'a> {
    pub(crate) fn resolve(state: &'a AppState, task: &ClaimedTask) -> Self {
        Self {
            access: crate::skills::TaskToolAccess::resolve(state, Some(task)),
            child: child_allowed_capabilities(state, task),
        }
    }

    pub(crate) fn allows(&self, capability: &str) -> bool {
        // Dynamic descriptors have no registry alias. Dispatch checks the
        // exact skill token with the same principal/provider/deny policy.
        self.child
            .as_ref()
            .is_none_or(|scope| scope.contains(capability))
            && self.access.allows(capability, None)
    }
}

pub(crate) fn planner_mcp_tools_for_task(
    state: &AppState,
    task: &ClaimedTask,
    loaded_mcp_capabilities: &BTreeSet<String>,
) -> Vec<crate::mcp_runtime::McpToolDescriptor> {
    let mut tools = state
        .mcp_planner_tools()
        .into_iter()
        .map(|tool| (tool.capability.clone(), tool))
        .collect::<BTreeMap<_, _>>();
    for capability in loaded_mcp_capabilities {
        if let Some(tool) = state.mcp_tool(capability) {
            tools.insert(tool.capability.clone(), tool);
        }
    }
    if tools.is_empty() {
        return Vec::new();
    }
    let scope = TaskMcpScope::resolve(state, task);
    tools
        .into_values()
        .filter(|tool| scope.allows(&tool.capability))
        .collect()
}

pub(crate) fn planner_native_capability_groups_for_task(
    state: &AppState,
    task: &ClaimedTask,
) -> Vec<PlannerNativeCapabilityGroup> {
    planner_native_capability_groups_for_task_filtered(state, task, None)
}

pub(crate) fn planner_disclosed_native_capability_groups_for_task(
    state: &AppState,
    task: &ClaimedTask,
    loaded_skills: &BTreeSet<String>,
) -> Vec<PlannerNativeCapabilityGroup> {
    planner_native_capability_groups_for_task_filtered(state, task, Some(loaded_skills))
}

pub(crate) fn planner_loadable_capability_group_names_for_task(
    state: &AppState,
    task: &ClaimedTask,
    loaded_skills: &BTreeSet<String>,
) -> Vec<String> {
    planner_loadable_capability_group_members_for_task(state, task, loaded_skills)
        .into_keys()
        .collect()
}

pub(crate) fn planner_loadable_capability_group_members_for_task(
    state: &AppState,
    task: &ClaimedTask,
    loaded_skills: &BTreeSet<String>,
) -> BTreeMap<String, Vec<String>> {
    if child_allowed_capabilities(state, task).is_some() {
        return BTreeMap::new();
    }
    let Some(registry) = state.get_skills_registry() else {
        return BTreeMap::new();
    };
    let execution_policy = crate::task_execution_policy::effective_policy_for_task(state, task);
    let access = crate::skills::TaskToolAccess::resolve(state, Some(task));
    let mut skills = state.planner_available_skills_for_task(task);
    skills.sort();
    let loadable_skills = skills
        .into_iter()
        .filter(|skill| {
            registry.get(skill).is_some_and(|entry| {
                !entry.planner_eager_load
                    && !loaded_skills.contains(skill)
                    && registry
                        .planner_exposed_capabilities(skill)
                        .into_iter()
                        .any(|mapping| {
                            planner_mapping_visible(execution_policy, mapping)
                                && access.allows(skill, Some(&mapping.name))
                        })
            })
        })
        .collect::<Vec<_>>();
    let exact_skill_tokens = loadable_skills.iter().cloned().collect::<BTreeSet<_>>();
    let mut groups = loadable_skills
        .iter()
        .map(|skill| (skill.clone(), vec![skill.clone()]))
        .collect::<BTreeMap<_, _>>();

    for skill in &loadable_skills {
        let Some(group) = registry
            .get(skill)
            .and_then(|entry| entry.group.as_deref())
            .and_then(planner_registry_group_token)
        else {
            continue;
        };
        if exact_skill_tokens.contains(&group) {
            continue;
        }
        groups.entry(group).or_default().push(skill.clone());
    }
    groups
}

fn planner_registry_group_token(group: &str) -> Option<String> {
    let mut token = String::with_capacity(group.len());
    let mut last_was_separator = false;
    for ch in group.trim().chars() {
        let normalized = if ch.is_ascii_alphanumeric() {
            last_was_separator = false;
            ch.to_ascii_lowercase()
        } else if matches!(ch, '_' | '-' | '.') {
            last_was_separator = false;
            ch
        } else {
            if last_was_separator {
                continue;
            }
            last_was_separator = true;
            '_'
        };
        token.push(normalized);
    }
    let token = token.trim_matches('_');
    (!token.is_empty() && token.len() <= 64).then(|| token.to_string())
}

fn planner_native_capability_groups_for_task_filtered(
    state: &AppState,
    task: &ClaimedTask,
    loaded_skills: Option<&BTreeSet<String>>,
) -> Vec<PlannerNativeCapabilityGroup> {
    let allowed = child_allowed_capabilities(state, task);
    let execution_policy = crate::task_execution_policy::effective_policy_for_task(state, task);
    let access = crate::skills::TaskToolAccess::resolve(state, Some(task));
    let mut skills = state.planner_available_skills_for_task(task);
    skills.sort();
    let mut used_tool_names = BTreeSet::new();
    let mut groups = Vec::new();
    let Some(registry) = state.get_skills_registry() else {
        return groups;
    };
    for (index, skill) in skills.into_iter().enumerate() {
        let Some(entry) = registry.get(&skill) else {
            continue;
        };
        if allowed.is_none()
            && loaded_skills
                .is_some_and(|loaded| !entry.planner_eager_load && !loaded.contains(&skill))
        {
            continue;
        }
        let exposed_capabilities = registry.planner_exposed_capabilities(&skill);
        let input_schema = registry
            .manifest(&skill)
            .and_then(|manifest| manifest.input_schema);
        let capability_argument_schemas = exposed_capabilities
            .iter()
            .filter(|mapping| {
                let name = mapping.name.trim();
                !name.is_empty()
                    && planner_mapping_visible(execution_policy, mapping)
                    && access.allows(&skill, Some(name))
                    && allowed
                        .as_ref()
                        .is_none_or(|allowed| allowed.contains(name))
            })
            .map(|mapping| {
                let schema = claw_core::skill_registry::planner_capability_argument_schema(
                    input_schema.as_ref(),
                    mapping,
                )
                .unwrap_or_else(|error| panic!("{error}"));
                (
                    mapping.name.clone(),
                    bind_runtime_argument_schema(state, &skill, schema),
                )
            })
            .collect::<BTreeMap<_, _>>();
        let capability_names = capability_argument_schemas
            .keys()
            .filter(|name| {
                allowed
                    .as_ref()
                    .is_none_or(|allowed| allowed.contains(name.as_str()))
            })
            .cloned()
            .collect::<Vec<_>>();
        let capability_descriptions = exposed_capabilities
            .iter()
            .filter(|mapping| capability_names.contains(&mapping.name))
            .map(|mapping| {
                (
                    mapping.name.clone(),
                    planner_capability_leaf_description(mapping),
                )
            })
            .collect::<BTreeMap<_, _>>();
        if capability_names.is_empty() {
            continue;
        }
        // A scoped child may retain only one leaf from a multi-action skill.
        // Keep its disclosed tool identity tied to that exact capability.
        let tool_identity = if allowed.is_some() && capability_names.len() == 1 {
            capability_names[0].as_str()
        } else {
            skill.as_str()
        };
        let tool_name =
            native_capability_group_tool_name(tool_identity, index, &mut used_tool_names);
        let mut description_parts = vec!["runtime_capability_group_v1".to_string()];
        if let Some(description) = entry
            .description
            .as_deref()
            .map(str::trim)
            .filter(|description| !description.is_empty())
        {
            description_parts.push(format!("purpose={}", compact_leaf_description(description)));
        }
        let semantic_tags = entry
            .semantic_tags
            .iter()
            .map(|tag| tag.trim())
            .filter(|tag| !tag.is_empty())
            .take(8)
            .collect::<Vec<_>>();
        if !semantic_tags.is_empty() {
            description_parts.push(format!("semantic_tags={}", semantic_tags.join("|")));
        }
        let leaf_contracts = exposed_capabilities
            .into_iter()
            .filter(|mapping| mapping.description.is_some() || !mapping.semantic_tags.is_empty())
            .filter(|mapping| capability_names.contains(&mapping.name))
            .map(planner_capability_hint)
            .collect::<Vec<_>>();
        if !leaf_contracts.is_empty() {
            description_parts.push(format!("leaf_contracts={}", leaf_contracts.join(";")));
        }
        let description = description_parts
            .join("; ")
            .chars()
            .take(NATIVE_GROUP_DESCRIPTION_CHAR_BUDGET)
            .collect();
        groups.push(PlannerNativeCapabilityGroup {
            skill_name: skill,
            tool_name,
            description,
            capability_names,
            capability_argument_schemas,
            capability_descriptions,
        });
    }
    groups
}

fn bind_runtime_argument_schema(state: &AppState, skill: &str, mut schema: Value) -> Value {
    if skill != "subagent" {
        return schema;
    }
    // Both native delegation paths enqueue durable children. Keep the general
    // registry schema intact for other callers, including the inline adapter.
    for pointer in [
        "/properties/capability_argument_constraints",
        "/properties/children/items/properties/capability_argument_constraints",
    ] {
        if let Some(fields) = schema.pointer_mut(pointer).and_then(Value::as_object_mut) {
            fields.insert("description".into(), Value::String(
                r#"Freeze each explicit restriction. For a whole-file read scoped only to one path, use allowed_args=[{"type":"object","required":["path"],"properties":{"path":{"enum":["file.ext"]}}}]. Leave read strategy to the child. Do not invent a line count, mode or range. Preserve all user, host and prior limits. For specified ranges bind both endpoints and mode. Numeric bounds and integer enum members are JSON numbers, never quoted."#.into(),
            ));
        }
    }
    for pointer in [
        "/properties/budget",
        "/properties/children/items/properties/budget",
    ] {
        if let Some(budget) = schema.pointer_mut(pointer).and_then(Value::as_object_mut) {
            if let Some(fields) = budget.get_mut("properties").and_then(Value::as_object_mut) {
                fields.remove("max_context_chars");
                if let Some(tokens) = fields.get_mut("max_tokens").and_then(Value::as_object_mut) {
                    tokens.insert("description".into(), Value::String(
                        "Omit by default. Supply only an explicitly requested total token ceiling. Includes input, reserved output, all retries and verification.".into(),
                    ));
                }
                budget.insert("description".into(), Value::String(
                    "Optional. Inherit the host allocation by omitting this object. Include only explicitly required limits. Never estimate a token count from the requested answer length.".into(),
                ));
            }
        }
    }
    let roles = crate::agent_runtime_contract::load_subagent_role_definitions(
        &state
            .skill_rt
            .workspace_root
            .join("configs/agent_guard.toml"),
    )
    .into_iter()
    .map(|role| Value::String(role.token))
    .collect::<Vec<_>>();
    if roles.is_empty() {
        return schema;
    }
    if let Some(role_schema) = schema.pointer_mut("/properties/role") {
        role_schema["enum"] = Value::Array(roles.clone());
    }
    if let Some(role_schema) = schema.pointer_mut("/properties/children/items/properties/role") {
        role_schema["enum"] = Value::Array(roles);
    }
    schema
}

fn native_capability_group_tool_name(
    skill: &str,
    index: usize,
    used: &mut BTreeSet<String>,
) -> String {
    let sanitized = skill
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                ch.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect::<String>();
    let sanitized = sanitized.trim_matches('_');
    let sanitized = if sanitized.is_empty() {
        "capability"
    } else {
        sanitized
    };
    let mut base = format!("call_{sanitized}")
        .chars()
        .take(NATIVE_GROUP_TOOL_NAME_CHAR_BUDGET)
        .collect::<String>();
    if used.insert(base.clone()) {
        return base;
    }
    let suffix = format!("_{}", index + 1);
    let prefix_budget = NATIVE_GROUP_TOOL_NAME_CHAR_BUDGET.saturating_sub(suffix.len());
    base = base.chars().take(prefix_budget).collect::<String>() + &suffix;
    used.insert(base.clone());
    base
}

pub(crate) fn child_allowed_capabilities(
    state: &AppState,
    task: &ClaimedTask,
) -> Option<BTreeSet<String>> {
    let payload = serde_json::from_str::<serde_json::Value>(&task.payload_json).ok()?;
    if !crate::repo::child_tasks::is_child_subagent_payload(&payload) {
        return None;
    }
    let registry = state.get_skills_registry();
    Some(
        payload
            .pointer("/child_task_contract/scope/allowed_capabilities")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| {
                registry
                    .as_ref()
                    .and_then(|registry| registry.canonical_planner_capability_name(value))
                    .unwrap_or(value)
                    .to_string()
            })
            .collect(),
    )
}

#[cfg(test)]
fn build_capability_map_for_task_with_detail(
    state: &AppState,
    task: &ClaimedTask,
    include_registry_skill_hints: bool,
) -> String {
    build_capability_map_for_task_with_scope(
        state,
        task,
        include_registry_skill_hints,
        None,
        &BTreeSet::new(),
    )
}

fn build_capability_map_for_task_with_scope(
    state: &AppState,
    task: &ClaimedTask,
    include_registry_skill_hints: bool,
    loaded_skills: Option<&BTreeSet<String>>,
    loaded_mcp_capabilities: &BTreeSet<String>,
) -> String {
    let execution_policy = crate::task_execution_policy::effective_policy_for_task(state, task);
    let planner_network_policy = crate::process_sandbox::ProcessNetworkPolicy::Deny;
    let sandbox_diagnostics = crate::process_sandbox::sandbox_backend_diagnostics(
        state.skill_rt.tools_policy.sandbox_backend,
        execution_policy.sandbox_mode,
        planner_network_policy,
    );
    let sandbox_hint = format!(
        "sandbox_runtime_v1={}",
        serde_json::to_string(&sandbox_diagnostics).unwrap_or_else(|_| {
            "{\"reason_code\":\"sandbox_diagnostics_encode_failed\"}".to_string()
        })
    );
    let execution_policy_hint = format!(
        "task_execution_policy_v1={}",
        execution_policy.to_machine_json()
    );
    let access = crate::skills::TaskToolAccess::resolve(state, Some(task));
    let all_visible = state.planner_visible_skills_for_task(task);
    let visible = state.planner_available_skills_for_task(task);
    let available_set = visible.iter().cloned().collect::<BTreeSet<_>>();
    let unavailable_hints = unavailable_skill_hints(state, &all_visible, &available_set);
    let allowed_child_capabilities = child_allowed_capabilities(state, task);
    let scoped_visible = if let (Some(registry), Some(loaded_skills)) =
        (state.get_skills_registry(), loaded_skills)
    {
        visible
            .iter()
            .filter(|skill| {
                allowed_child_capabilities.is_some()
                    || registry.get(skill).is_some_and(|entry| {
                        entry.planner_eager_load || loaded_skills.contains(*skill)
                    })
            })
            .cloned()
            .collect::<Vec<_>>()
    } else {
        visible.clone()
    };
    let mcp_tools = planner_mcp_tools_for_task(state, task, loaded_mcp_capabilities);
    let mut callable_capabilities = BTreeSet::new();
    if let Some(registry) = state.get_skills_registry() {
        for skill in &scoped_visible {
            callable_capabilities.extend(
                registry
                    .planner_exposed_capabilities(skill)
                    .into_iter()
                    .filter(|mapping| {
                        planner_mapping_visible(execution_policy, mapping)
                            && access.allows(skill, Some(&mapping.name))
                    })
                    .map(|mapping| mapping.name.clone()),
            );
        }
    }
    callable_capabilities.extend(mcp_tools.iter().map(|tool| tool.capability.clone()));
    if let Some(allowed) = allowed_child_capabilities.as_ref() {
        callable_capabilities.retain(|name| allowed.contains(name));
    }
    if callable_capabilities.is_empty() {
        let mut lines = vec![
            "Current runtime-available tool capabilities are unavailable; use chat only when no external retrieval or execution is needed.".to_string(),
            sandbox_hint,
            execution_policy_hint,
        ];
        if !unavailable_hints.is_empty() {
            lines.push("Enabled but unavailable capabilities omitted from planning:".to_string());
            lines.extend(unavailable_hints);
        }
        return lines.join("\n");
    }

    let mut grouped: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut layered: BTreeMap<PlannerCapabilityKind, BTreeSet<String>> = BTreeMap::new();
    if let Some(registry) = state.get_skills_registry() {
        for skill in &scoped_visible {
            let planner_kind = registry
                .planner_kind(skill)
                .unwrap_or(PlannerCapabilityKind::Skill);
            for mapping in registry.planner_exposed_capabilities(skill) {
                if !callable_capabilities.contains(&mapping.name) {
                    continue;
                }
                grouped
                    .entry(classify_skill(state, skill))
                    .or_default()
                    .insert(mapping.name.clone());
                layered
                    .entry(planner_kind)
                    .or_default()
                    .insert(mapping.name.clone());
            }
        }
    }

    let mut lines = vec![
        "runtime_callable_capability_catalog_v1".to_string(),
        "capability_value_contract=exact_catalog_token".to_string(),
        "Do not plan or call capabilities marked `runtime_availability: unavailable`; choose another available capability or explain the dependency gap.".to_string(),
        crate::agent_runtime_contract::runtime_protocol_hint_line(
            &crate::agent_runtime_contract::load_subagent_role_definitions(
                &state
                    .skill_rt
                    .workspace_root
                    .join("configs/agent_guard.toml"),
            ),
        ),
        crate::async_job_contract::async_job_protocol_hint_line(),
        sandbox_hint,
        execution_policy_hint,
    ];

    if !layered.is_empty() {
        lines.push("capability_layers_v1".to_string());
        for (kind, capabilities) in layered {
            let label = match kind {
                PlannerCapabilityKind::Tool => "tool_capabilities",
                PlannerCapabilityKind::Skill => "skill_capabilities",
                PlannerCapabilityKind::Workflow => "workflow_capabilities",
            };
            lines.push(format!(
                "- {label}: {}.",
                capabilities.into_iter().collect::<Vec<_>>().join(", ")
            ));
        }
    }

    for (group, capabilities) in grouped {
        let capability_text = capabilities.into_iter().collect::<Vec<_>>().join(", ");
        lines.push(format!(
            "- group={group}; callable_capabilities={capability_text}."
        ));
    }

    if include_registry_skill_hints {
        if let Some(registry) = state.get_skills_registry() {
            let mut hints = Vec::new();
            for skill in &scoped_visible {
                let Some(entry) = registry.get(skill) else {
                    continue;
                };
                if !registry
                    .planner_exposed_capabilities(skill)
                    .into_iter()
                    .any(|mapping| callable_capabilities.contains(&mapping.name))
                {
                    continue;
                }
                let aliases = entry
                    .aliases
                    .iter()
                    .map(|alias| alias.trim())
                    .filter(|alias| !alias.is_empty())
                    .take(6)
                    .collect::<Vec<_>>();
                let description = entry
                    .description
                    .as_deref()
                    .map(str::trim)
                    .filter(|description| !description.is_empty());
                let semantic_tags = entry
                    .semantic_tags
                    .iter()
                    .map(|tag| tag.trim())
                    .filter(|tag| !tag.is_empty())
                    .take(8)
                    .collect::<Vec<_>>();
                let validation_actions = entry
                    .validation_actions
                    .iter()
                    .map(|action| action.trim())
                    .filter(|action| !action.is_empty())
                    .take(6)
                    .collect::<Vec<_>>();
                let capability_tokens = entry
                    .resolved_capabilities
                    .iter()
                    .map(|capability| capability.as_token())
                    .take(8)
                    .collect::<Vec<_>>();
                let planner_capability_tokens = registry
                    .planner_exposed_capabilities(skill)
                    .into_iter()
                    .filter(|mapping| callable_capabilities.contains(&mapping.name))
                    .map(planner_capability_hint)
                    .take(12)
                    .collect::<Vec<_>>();
                let supported_os = entry
                    .supported_os
                    .iter()
                    .map(|os| os.trim())
                    .filter(|os| !os.is_empty())
                    .take(6)
                    .collect::<Vec<_>>();
                let required_bins = entry
                    .required_bins
                    .iter()
                    .map(|bin| bin.trim())
                    .filter(|bin| !bin.is_empty())
                    .take(8)
                    .collect::<Vec<_>>();
                let optional_bins = entry
                    .optional_bins
                    .iter()
                    .map(|bin| bin.trim())
                    .filter(|bin| !bin.is_empty())
                    .take(8)
                    .collect::<Vec<_>>();
                let platform_notes = entry
                    .platform_notes
                    .iter()
                    .map(|note| note.trim())
                    .filter(|note| !note.is_empty())
                    .take(2)
                    .collect::<Vec<_>>();
                let planner_kind = registry
                    .planner_kind(skill)
                    .unwrap_or(PlannerCapabilityKind::Skill);
                if aliases.is_empty()
                    && description.is_none()
                    && semantic_tags.is_empty()
                    && validation_actions.is_empty()
                    && planner_capability_tokens.is_empty()
                    && capability_tokens.is_empty()
                    && supported_os.is_empty()
                    && required_bins.is_empty()
                    && optional_bins.is_empty()
                    && platform_notes.is_empty()
                    && entry.retryable.is_none()
                    && entry.requires_confirmation.is_none()
                    && !entry.preferred_over_run_cmd
                    && planner_kind == PlannerCapabilityKind::Skill
                {
                    continue;
                }
                let mut parts = Vec::new();
                parts.push(format!("planner_kind: {}", planner_kind.as_token()));
                if let Some(description) = description {
                    parts.push(description.to_string());
                }
                if !semantic_tags.is_empty() {
                    parts.push(format!("semantic_tags: {}", semantic_tags.join(", ")));
                }
                if entry.preferred_over_run_cmd {
                    parts.push("prefer over run_cmd when semantics match".to_string());
                }
                if let Some(permission_profile) = skill_permission_profile_hint(entry) {
                    parts.push(format!("permission_profile={permission_profile}"));
                }
                if !validation_actions.is_empty() {
                    parts.push(format!(
                        "validation_actions: {}",
                        validation_actions.join(", ")
                    ));
                }
                if !planner_capability_tokens.is_empty() {
                    parts.push(format!(
                        "planner_capabilities: {}",
                        planner_capability_tokens.join("; ")
                    ));
                }
                if let Some(retryable) = entry.retryable {
                    parts.push(format!("retryable: {retryable}"));
                }
                if let Some(requires_confirmation) = entry.requires_confirmation {
                    parts.push(format!("requires_confirmation: {requires_confirmation}"));
                }
                if !entry.confirmation_exempt_when.is_empty() {
                    let exemptions = entry
                        .confirmation_exempt_when
                        .iter()
                        .take(4)
                        .map(|matcher| {
                            matcher
                                .iter()
                                .map(|(key, value)| {
                                    format!("{key}={}", compact_toml_value_token(value))
                                })
                                .collect::<Vec<_>>()
                                .join("+")
                        })
                        .collect::<Vec<_>>()
                        .join(" | ");
                    parts.push(format!("confirmation_exempt_when: {exemptions}"));
                }
                parts.extend(skill_availability::availability_metadata_parts(
                    &skill_availability::evaluate_entry_availability(entry),
                ));
                if !capability_tokens.is_empty() {
                    parts.push(format!("capabilities: {}", capability_tokens.join(", ")));
                }
                if !supported_os.is_empty() {
                    parts.push(format!("supported_os: {}", supported_os.join(", ")));
                }
                if !required_bins.is_empty() {
                    parts.push(format!("required_bins: {}", required_bins.join(", ")));
                }
                if !optional_bins.is_empty() {
                    parts.push(format!("optional_bins: {}", optional_bins.join(", ")));
                }
                if !platform_notes.is_empty() {
                    parts.push(format!("platform_notes: {}", platform_notes.join(" | ")));
                }
                if !aliases.is_empty() {
                    parts.push(format!("aliases: {}", aliases.join(", ")));
                }
                hints.push(format!("  - {skill}: {}", parts.join("; ")));
            }
            if !hints.is_empty() {
                lines.push("Registry skill hints:".to_string());
                lines.extend(hints);
            }
        }
    }

    if !mcp_tools.is_empty() {
        lines.push("mcp_tools:".to_string());
        for tool in &mcp_tools {
            let description = tool
                .description
                .as_deref()
                .unwrap_or_default()
                .replace(['\n', '\r'], " ")
                .chars()
                .take(240)
                .collect::<String>();
            let mut fields = vec![
                format!("server={}", tool.server_id),
                format!("effect={}", tool.policy.effect),
                format!("risk={}", tool.policy.risk_level),
                format!("idempotent={}", tool.policy.idempotent),
            ];
            if !tool.required_args.is_empty() {
                fields.push(format!("required={}", tool.required_args.join("|")));
            }
            if !tool.optional_args.is_empty() {
                fields.push(format!("optional={}", tool.optional_args.join("|")));
            }
            if !description.is_empty() {
                fields.push(format!("description={description}"));
            }
            lines.push(format!("  - {}: {}", tool.capability, fields.join(",")));
        }
    }

    if let Some(loaded_skills) = loaded_skills {
        let loadable = planner_loadable_capability_group_names_for_task(state, task, loaded_skills);
        if !loadable.is_empty() {
            lines.push(format!("loadable_capability_groups={}", loadable.join(",")));
            lines.push(loader_contract::planner_hint(&loadable));
        }
    }

    if !unavailable_hints.is_empty() {
        lines.push("Enabled but unavailable capabilities omitted from planning:".to_string());
        lines.extend(unavailable_hints);
    }

    lines.join("\n")
}

fn compact_toml_value_token(value: &toml::Value) -> String {
    match value {
        toml::Value::String(s) => s.clone(),
        toml::Value::Boolean(v) => v.to_string(),
        toml::Value::Integer(v) => v.to_string(),
        toml::Value::Float(v) => v.to_string(),
        toml::Value::Array(values) => values
            .iter()
            .map(compact_toml_value_token)
            .collect::<Vec<_>>()
            .join("|"),
        _ => value.to_string(),
    }
}

fn unavailable_skill_hints(
    state: &AppState,
    all_visible: &[String],
    available_set: &BTreeSet<String>,
) -> Vec<String> {
    let Some(registry) = state.get_skills_registry() else {
        return Vec::new();
    };
    let mut hints = Vec::new();
    for skill in all_visible {
        if available_set.contains(skill) {
            continue;
        }
        let Some(entry) = registry.get(skill) else {
            continue;
        };
        let availability = skill_availability::evaluate_entry_availability(entry);
        if availability.is_available() {
            continue;
        }
        hints.push(format!(
            "  - {skill}: {}",
            skill_availability::availability_metadata_parts(&availability).join("; ")
        ));
    }
    hints
}
