#![cfg_attr(not(test), allow(dead_code))]

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::{AppState, LoopState};
use crate::agent_runtime_contract::SubagentRoleDefinition;

pub(super) const SUBAGENT_STOP_SIGNAL_INVALID_ROLE: &str = "subagent_invalid_role";
pub(super) const SUBAGENT_STOP_SIGNAL_CAPABILITY_POLICY_REJECTED: &str =
    "subagent_capability_policy_rejected";
pub(super) const SUBAGENT_STOP_SIGNAL_REQUIRED_CHILD_FAILED: &str =
    "subagent_required_child_failed";
pub(super) const SUBAGENT_STOP_SIGNAL_INVALID_RESULT_CONTRACT: &str =
    "subagent_result_contract_invalid";
pub(super) const SUBAGENT_STOP_SIGNAL_INVALID_ARGUMENT_CONSTRAINTS: &str =
    "subagent_argument_constraints_invalid";
pub(super) const SUBAGENT_STOP_SIGNAL_ARGUMENT_REPAIR_EXHAUSTED: &str =
    "subagent_argument_repair_exhausted";
pub(super) const SUBAGENT_STOP_SIGNAL_CHILD_CAPACITY_SHORTFALL:&str="subagent_child_capacity_shortfall";
pub(super) const SUBAGENT_STOP_SIGNAL_DUPLICATE_READ: &str = "subagent_duplicate_read";
pub(super) const SUBAGENT_STOP_SIGNAL_CHILD_TOKEN_SHORTFALL: &str = "subagent_child_token_shortfall";
pub(super) const SUBAGENT_STOP_SIGNAL_UNSUPPORTED_CONTEXT_BUDGET: &str =
    "subagent_durable_max_context_chars_unsupported";
pub(super) const SUBAGENT_STOP_SIGNAL_BATCH_TOO_LARGE: &str = "subagent_queue_batch_too_large";
pub(super) const SUBAGENT_STOP_SIGNAL_QUEUE_FULL: &str = "subagent_queue_full";
const MAX_SUBAGENT_CONTEXT_REFS: usize = 16;
const MAX_SUBAGENT_CAPABILITIES: usize = 32;
const MAX_SUBAGENT_RESULT_CONTRACT_KEYS: usize = 16;
const DEFAULT_MAX_PARALLEL_READONLY: u64 = 4;
const DEFAULT_JOIN_WAIT_MS: u64 = 30_000;

#[path = "subagent_runtime_batch.rs"]
mod subagent_runtime_batch;
#[path = "subagent_runtime_context.rs"]
mod subagent_runtime_context;
#[path = "subagent_runtime_model.rs"]
mod subagent_runtime_model;
#[path = "subagent_runtime_persistent.rs"]
mod subagent_runtime_persistent;

pub(super) use subagent_runtime_persistent::{resume_child_graph_before_planner,defer_until_join};

use subagent_runtime_context::{
    context_evidence_action, context_evidence_combined_excerpt,
    context_evidence_has_available_excerpt, context_evidence_paths, context_evidence_summary,
    context_evidence_summary_from_items,
};

pub(super) async fn run_readonly_child_agent_loop(
    state: &AppState,
    task: &crate::ClaimedTask,
    child_input: &Value,
    runtime_deadline_ms: Option<u64>,
) -> Result<Value, String> {
    subagent_runtime_model::run_readonly_child_agent_loop(
        state,
        task,
        child_input,
        runtime_deadline_ms,
    )
    .await
}

#[derive(Debug, Clone)]
pub(super) struct SubagentRuntimeConfig {
    role_definitions: Vec<SubagentRoleDefinition>,
    enabled: bool,
    max_concurrent_threads_per_session: u64,
    join_wait_ms: u64,
    max_spawn_depth: u64,
    interrupt_message: bool,
    legacy_config_key_used: bool,
    max_running_threads_global: Option<u64>,
    // v1 replay compatibility only. New child requests never inherit it.
    max_parallel_readonly: u64,
    default_timeout_ms: Option<u64>,
    context_evidence_root: Option<PathBuf>,
    resolved_model_policies: BTreeMap<String, crate::agent_runtime_contract::ResolvedModelPolicy>,
}

impl Default for SubagentRuntimeConfig {
    fn default() -> Self {
        Self {
            role_definitions: crate::agent_runtime_contract::default_subagent_role_definitions(),
            enabled: true,
            max_concurrent_threads_per_session: DEFAULT_MAX_PARALLEL_READONLY,
            join_wait_ms: DEFAULT_JOIN_WAIT_MS,
            max_spawn_depth: 2,
            interrupt_message: true,
            legacy_config_key_used: false,
            max_running_threads_global: None,
            max_parallel_readonly: DEFAULT_MAX_PARALLEL_READONLY,
            default_timeout_ms: None,
            context_evidence_root: None,
            resolved_model_policies: BTreeMap::new(),
        }
    }
}

impl SubagentRuntimeConfig {
    pub(super) fn resolve_role(&self, token: &str) -> Option<&SubagentRoleDefinition> {
        let token = normalize_machine_token(token);
        self.role_definitions
            .iter()
            .find(|definition| definition.token == token)
    }

    fn trace_summary(&self) -> Value {
        json!({
            "schema_version": 2,
            "allowed_roles": self.role_definitions
                .iter()
                .map(|definition| definition.token.as_str())
                .collect::<Vec<_>>(),
            "role_definitions": self.role_definitions
                .iter()
                .map(role_definition_summary)
                .collect::<Vec<_>>(),
            "resolved_model_policies": self.resolved_model_policies,
            "enabled": self.enabled,
            "max_concurrent_threads_per_session": self.max_concurrent_threads_per_session,
            "join_wait_ms": self.join_wait_ms,
            "max_spawn_depth": self.max_spawn_depth,
            "interrupt_message": self.interrupt_message,
            "legacy_config_key_used": self.legacy_config_key_used,
            "max_running_threads_global": self.max_running_threads_global,
            "max_parallel_readonly": self.max_parallel_readonly,
            "legacy_default_timeout_ms": self.default_timeout_ms,
            "context_evidence_enabled": self.context_evidence_root.is_some(),
            "inline_write_enabled": false,
            "persistent_worktree_write_enabled": true,
            "external_publish_enabled": false,
        })
    }
}

fn normalize_machine_token(value: &str) -> String {
    value.trim().to_ascii_lowercase().replace('-', "_")
}

pub(super) fn load_subagent_runtime_config(state: &AppState) -> SubagentRuntimeConfig {
    let path = state
        .skill_rt
        .workspace_root
        .join("configs/agent_guard.toml");
    let mut config = load_subagent_runtime_config_from_path(&path);
    config.context_evidence_root = Some(state.skill_rt.files_root().clone());
    if let Ok(app_config) =
        claw_core::config::AppConfig::load(&state.reload_ctx.config_path_for_reload)
    {
        config.max_running_threads_global = Some(app_config.worker.concurrency.max(1) as u64);
        config.resolved_model_policies = config
            .role_definitions
            .iter()
            .filter_map(|role| {
                crate::agent_runtime_contract::resolve_model_policy(
                    &app_config.llm,
                    &role.model_policy,
                )
                .ok()
                .map(|policy| (role.token.clone(), policy))
            })
            .collect();
    }
    config
}

fn load_subagent_runtime_config_from_path(path: &Path) -> SubagentRuntimeConfig {
    let mut config = SubagentRuntimeConfig::default();
    let Some(root) = std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| toml::from_str::<toml::Value>(&raw).ok())
    else {
        return config;
    };
    let Some(subagents) = root
        .get("agent")
        .and_then(|agent| agent.get("subagents"))
        .and_then(toml::Value::as_table)
    else {
        return config;
    };
    config.role_definitions = crate::agent_runtime_contract::load_subagent_role_definitions(path);
    config.enabled = subagents
        .get("enabled")
        .and_then(toml::Value::as_bool)
        .unwrap_or(true);
    if let Some(value) = subagents
        .get("max_concurrent_threads_per_session")
        .and_then(toml::Value::as_integer)
        .filter(|value| *value > 0)
    {
        config.max_concurrent_threads_per_session = value as u64;
    } else if let Some(value) = subagents
        .get("max_parallel_readonly")
        .and_then(toml::Value::as_integer)
        .filter(|value| *value > 0)
    {
        config.max_concurrent_threads_per_session = value as u64;
        config.legacy_config_key_used = true;
    }
    config.max_parallel_readonly = config.max_concurrent_threads_per_session;
    config.join_wait_ms = subagents
        .get("join_wait_ms")
        .and_then(toml::Value::as_integer)
        .filter(|value| *value > 0)
        .map(|value| (value as u64).clamp(100, 300_000))
        .unwrap_or(DEFAULT_JOIN_WAIT_MS);
    config.max_spawn_depth = subagents
        .get("max_spawn_depth")
        .and_then(toml::Value::as_integer)
        .filter(|value| *value > 0)
        .map(|value| (value as u64).clamp(1, 16))
        .unwrap_or(config.max_spawn_depth);
    config.interrupt_message = subagents
        .get("interrupt_message")
        .and_then(toml::Value::as_bool)
        .unwrap_or(true);
    // v1 compatibility only. A legacy value is traceable but never becomes
    // the default v2 runtime deadline.
    config.default_timeout_ms = subagents
        .get("default_timeout_ms")
        .and_then(toml::Value::as_integer)
        .filter(|value| *value > 0)
        .map(|value| (value as u64).clamp(1_000, 3_600_000));
    config.legacy_config_key_used |= config.default_timeout_ms.is_some();
    config
}

#[cfg(test)]
pub(super) fn record_subagent_action(
    loop_state: &mut LoopState,
    global_step: usize,
    step_in_round: usize,
    role: &str,
    objective: &str,
    context_refs: &[String],
    options: SubagentActionOptions,
) -> Option<&'static str> {
    record_subagent_action_with_config(
        loop_state,
        global_step,
        step_in_round,
        role,
        objective,
        context_refs,
        options,
        &SubagentRuntimeConfig::default(),
    )
}

pub(super) fn record_subagent_action_with_config(
    loop_state: &mut LoopState,
    global_step: usize,
    step_in_round: usize,
    role: &str,
    objective: &str,
    context_refs: &[String],
    options: SubagentActionOptions,
    config: &SubagentRuntimeConfig,
) -> Option<&'static str> {
    let role_token = role.trim();
    let Some(role) = config.resolve_role(role_token).cloned() else {
        loop_state.task_observations.push(json!({
            "schema_version": 1,
            "owner_layer": "subagent_runtime",
            "status": "rejected",
            "error_code": "subagent_role_not_allowed",
            "role": role_token,
            "allowed_roles": config.role_definitions
                .iter()
                .map(|definition| definition.token.as_str())
                .collect::<Vec<_>>(),
            "runtime_config": config.trace_summary(),
            "write_enabled": false,
            "external_publish_enabled": false,
            "global_step": global_step,
            "step_in_round": step_in_round,
            "round_no": loop_state.round_no,
        }));
        return Some(SUBAGENT_STOP_SIGNAL_INVALID_ROLE);
    };
    let child_run_id = format!(
        "subagent:{}:{}:{}",
        loop_state.round_no, step_in_round, role.token
    );
    let context_refs = safe_context_refs(context_refs);
    let allowed_capabilities = safe_machine_token_list(&options.allowed_capabilities);
    let context_ref_count = context_refs.len();
    let allowed_capability_count = allowed_capabilities.len();
    let role_metadata = role_metadata_summary(&role, config);
    let budget_summary = subagent_budget_summary(options.budget.as_ref(), config);
    let timeout_policy = subagent_timeout_policy(&budget_summary);
    let cancellation_policy = subagent_cancellation_policy(&timeout_policy);
    let context_evidence = context_evidence_summary(&context_refs, &options, config);
    let content_excerpt = context_evidence_combined_excerpt(&context_evidence);
    let content_paths = context_evidence_paths(&context_evidence);
    let content_excerpt_present = context_evidence_has_available_excerpt(&context_evidence);
    let child_status = if content_excerpt_present {
        "ready"
    } else {
        "needs_more_evidence"
    };
    let child_outcome_code = if content_excerpt_present {
        "subagent_inline_readonly_ready"
    } else {
        "subagent_inline_readonly_needs_more_evidence"
    };
    let scheduler_status = if content_excerpt_present {
        "ready_for_model"
    } else {
        "waiting_for_evidence"
    };
    let scheduler_reason_code = if content_excerpt_present {
        "readonly_subagent_context_evidence_ready"
    } else {
        "readonly_subagent_context_evidence_required"
    };
    let mut observation = json!({
        "schema_version": 1,
        "owner_layer": "subagent_runtime",
        "status": "accepted",
        "execution_mode": "inline_readonly_child_run",
        "child_run_id": child_run_id.as_str(),
        "role": role.token,
        "role_metadata": role_metadata,
        "objective_present": !objective.trim().is_empty(),
        "objective_char_count": objective.chars().count(),
        "context_refs": &context_refs,
        "context_ref_count": context_ref_count,
        "allowed_capabilities": &allowed_capabilities,
        "allowed_capability_count": allowed_capability_count,
        "runtime_config": config.trace_summary(),
        "budget": budget_summary,
        "timeout_policy": timeout_policy,
        "cancellation_policy": cancellation_policy,
        "parent_task_ref": machine_ref_or_empty(options.parent_task_id.as_deref().unwrap_or_default()),
        "context_slice": context_slice_summary(options.context_slice.as_ref()),
        "result_contract": result_contract_summary(options.result_contract.as_ref()),
        "child_request": child_request_envelope(
            child_run_id.as_str(),
            &role,
            context_ref_count,
            allowed_capability_count,
            options.budget.as_ref(),
            config,
            child_status,
        ),
        "scheduler": {
            "status": scheduler_status,
            "reason_code": scheduler_reason_code,
            "lease_required": false,
            "checkpoint_required": false,
            "max_parallel_readonly": config.max_parallel_readonly,
            "child_request_ref": child_run_id.as_str(),
        },
        "merge_contract": {
            "strategy": "append_child_trace_summary",
            "parent_trace_event_type": "subagent",
            "child_trace_merge_status": if content_excerpt_present { "pending" } else { "not_started" },
            "result_status": child_status,
            "failure_isolated": true,
        },
        "child_run_summary": {
            "child_run_id": child_run_id.as_str(),
            "status": child_status,
            "result_status": child_status,
            "trace_merge_status": if content_excerpt_present { "pending" } else { "not_started" },
            "role": role.token,
            "context_ref_count": context_ref_count,
            "allowed_capability_count": allowed_capability_count,
            "role_family": role.family,
            "write_enabled": false,
            "external_publish_enabled": false,
            "failure_isolated": true
        },
        "child_result": {
            "schema_version": 1,
            "status": child_status,
            "result_status": child_status,
            "outcome_code": child_outcome_code,
            "role": role.token,
            "role_family": role.family,
            "context_ref_count": context_ref_count,
            "allowed_capability_count": allowed_capability_count,
            "result_contract_present": options.result_contract.is_some(),
            "result_contract_required": role.result_contract_required,
            "write_enabled": false,
            "external_publish_enabled": false,
            "failure_isolated": true
        },
        "write_enabled": false,
        "external_publish_enabled": false,
        "failure_isolated": true,
        "global_step": global_step,
        "step_in_round": step_in_round,
        "round_no": loop_state.round_no,
    });
    if let Some(object) = observation.as_object_mut() {
        object.insert("output_format".to_string(), json!("machine_json"));
        object.insert(
            "action".to_string(),
            json!(context_evidence_action(&context_evidence)),
        );
        object.insert(
            "path".to_string(),
            json!(content_paths
                .first()
                .map(String::as_str)
                .unwrap_or_default()),
        );
        object.insert("paths".to_string(), json!(content_paths));
        object.insert("excerpt".to_string(), json!(content_excerpt.as_str()));
        object.insert(
            "content_excerpt".to_string(),
            json!(content_excerpt.as_str()),
        );
        object.insert("context_evidence".to_string(), context_evidence);
        if let Some(child_result) = object
            .get_mut("child_result")
            .and_then(Value::as_object_mut)
        {
            child_result.insert("output_format".to_string(), json!("machine_json"));
            child_result.insert(
                "content_excerpt_present".to_string(),
                json!(content_excerpt_present),
            );
        }
    }
    loop_state.task_observations.push(observation);
    None
}

#[cfg(test)]
pub(super) fn record_subagent_action_from_args(
    loop_state: &mut LoopState,
    global_step: usize,
    step_in_round: usize,
    args: &Value,
) -> Option<&'static str> {
    record_subagent_action_from_args_with_config(
        loop_state,
        global_step,
        step_in_round,
        args,
        &SubagentRuntimeConfig::default(),
    )
}

pub(super) fn record_subagent_action_from_args_with_config(
    loop_state: &mut LoopState,
    global_step: usize,
    step_in_round: usize,
    args: &Value,
    config: &SubagentRuntimeConfig,
) -> Option<&'static str> {
    let action = args.get("action").and_then(Value::as_str);
    let is_explicit_single = action == Some("inline_readonly");
    if !is_explicit_single {
        if let Some(stop_signal) =
            subagent_runtime_batch::record_subagent_batch_action_from_args_with_config(
                loop_state,
                global_step,
                step_in_round,
                args,
                config,
            )
        {
            return stop_signal;
        }
    }
    let (role, objective, context_refs, options) = subagent_action_parts_from_args(args);
    record_subagent_action_with_config(
        loop_state,
        global_step,
        step_in_round,
        &role,
        &objective,
        &context_refs,
        options,
        config,
    )
}

pub(super) fn persistent_child_task_requested(args: &Value) -> bool {
    subagent_runtime_persistent::persistent_child_task_requested(args)
}

pub(super) fn record_persistent_child_task_from_args(
    state: &AppState,
    task: &crate::ClaimedTask,
    loop_state: &mut LoopState,
    global_step: usize,
    step_in_round: usize,
    args: &Value,
    config: &SubagentRuntimeConfig,
) -> Result<Option<&'static str>, &'static str> {
    subagent_runtime_persistent::record_persistent_child_task_from_args(
        state,
        task,
        loop_state,
        global_step,
        step_in_round,
        args,
        config,
    )
}

pub(super) fn record_durable_readonly_child_task_from_args(
    state: &AppState,
    task: &crate::ClaimedTask,
    loop_state: &mut LoopState,
    global_step: usize,
    step_in_round: usize,
    args: &Value,
    config: &SubagentRuntimeConfig,
) -> Result<Option<&'static str>, &'static str> {
    subagent_runtime_persistent::record_durable_readonly_child_task_from_args(
        state,
        task,
        loop_state,
        global_step,
        step_in_round,
        args,
        config,
    )
}

#[allow(dead_code)]
pub(super) async fn maybe_run_model_assisted_subagent(
    state: &AppState,
    task: &crate::ClaimedTask,
    loop_state: &mut LoopState,
    global_step: usize,
    step_in_round: usize,
    args: &Value,
) {
    subagent_runtime_model::maybe_run_model_assisted_subagent(
        state,
        task,
        loop_state,
        global_step,
        step_in_round,
        args,
    )
    .await;
}

#[cfg(test)]
pub(super) fn apply_model_assisted_child_result_for_test(
    loop_state: &mut LoopState,
    global_step: usize,
    step_in_round: usize,
    child_result: Value,
) -> bool {
    subagent_runtime_model::apply_model_assisted_child_result(
        loop_state,
        global_step,
        step_in_round,
        child_result,
    )
}

#[cfg(test)]
pub(super) fn apply_model_assisted_batch_results_for_test(
    loop_state: &mut LoopState,
    global_step: usize,
    step_in_round: usize,
    results: Vec<(String, bool, Value)>,
) -> bool {
    subagent_runtime_model::apply_model_assisted_batch_results(
        loop_state,
        global_step,
        step_in_round,
        results,
    )
}

#[cfg(test)]
pub(super) fn parse_child_model_result_for_test(raw: &str) -> Value {
    subagent_runtime_model::parse_child_model_result_for_test(raw)
}

#[cfg(test)]
pub(super) fn parse_child_loop_result_for_test(
    raw: &str,
    role: &str,
    context_refs: &Value,
    result_contract: &Value,
) -> Value {
    subagent_runtime_model::parse_child_loop_result_for_test(
        raw,
        role,
        context_refs,
        result_contract,
    )
}

pub(super) struct SubagentActionOptions {
    allowed_capabilities: Vec<String>,
    budget: Option<Value>,
    parent_task_id: Option<String>,
    context_slice: Option<Value>,
    result_contract: Option<Value>,
}

impl Default for SubagentActionOptions {
    fn default() -> Self {
        Self {
            allowed_capabilities: Vec::new(),
            budget: None,
            parent_task_id: None,
            context_slice: None,
            result_contract: None,
        }
    }
}

fn subagent_action_parts_from_args(
    args: &Value,
) -> (String, String, Vec<String>, SubagentActionOptions) {
    let role = args
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let objective = args
        .get("objective")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let context_refs = args
        .get("context_refs")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .or_else(|| context_refs_from_context_slice(args.get("context_slice")))
        .unwrap_or_default();
    let options = SubagentActionOptions {
        allowed_capabilities: args
            .get("allowed_capabilities")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        budget: args.get("budget").cloned(),
        parent_task_id: args
            .get("parent_task_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        context_slice: args.get("context_slice").cloned(),
        result_contract: args.get("result_contract").cloned(),
    };
    (role, objective, context_refs, options)
}

fn context_refs_from_context_slice(context_slice: Option<&Value>) -> Option<Vec<String>> {
    let context_slice = context_slice?.as_object()?;
    for key in ["refs", "evidence_refs", "context_refs"] {
        if let Some(items) = context_slice.get(key).and_then(Value::as_array) {
            return Some(
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect(),
            );
        }
    }
    None
}

fn safe_context_refs(context_refs: &[String]) -> Vec<Value> {
    context_refs
        .iter()
        .take(MAX_SUBAGENT_CONTEXT_REFS)
        .map(|value| {
            let trimmed = value.trim();
            json!({
                "present": !trimmed.is_empty(),
                "char_count": trimmed.chars().count(),
                "ref": machine_ref_or_empty(trimmed),
            })
        })
        .collect()
}

fn safe_machine_token_list(values: &[String]) -> Vec<Value> {
    values
        .iter()
        .take(MAX_SUBAGENT_CAPABILITIES)
        .map(|value| {
            let token = machine_ref_or_empty(value.trim());
            json!({
                "present": !value.trim().is_empty(),
                "token": token,
            })
        })
        .collect()
}

fn subagent_budget_summary(budget: Option<&Value>, config: &SubagentRuntimeConfig) -> Value {
    let Some(budget) = budget.and_then(Value::as_object) else {
        return json!({
            "present": false,
            "runtime_deadline_ms": null,
            "join_wait_ms": config.join_wait_ms,
        });
    };
    let runtime_deadline_ms = budget
        .get("runtime_deadline_ms")
        .and_then(Value::as_u64)
        .or_else(|| budget.get("timeout_ms").and_then(Value::as_u64));
    let legacy_timeout_key_used =
        budget.get("timeout_ms").is_some() && budget.get("runtime_deadline_ms").is_none();
    json!({
        "present": true,
        "max_rounds": budget.get("max_rounds").and_then(Value::as_u64),
        "max_tool_calls": budget.get("max_tool_calls").and_then(Value::as_u64),
        "capability_call_limits": budget.get("capability_call_limits"),
        "max_context_chars": budget.get("max_context_chars").and_then(Value::as_u64),
        "max_tokens": budget.get("max_tokens").and_then(Value::as_u64),
        "runtime_deadline_ms": runtime_deadline_ms,
        "runtime_deadline_explicit": runtime_deadline_ms.is_some(),
        "legacy_timeout_key_used": legacy_timeout_key_used,
        "join_wait_ms": config.join_wait_ms,
    })
}

fn role_metadata_summary(role: &SubagentRoleDefinition, config: &SubagentRuntimeConfig) -> Value {
    json!({
        "schema_version": 2,
        "role": role.token,
        "role_family": role.family,
        "default_scope": role.default_scope,
        "tool_permission_profile": "read_only",
        "parallel_eligible": config.max_concurrent_threads_per_session > 1,
        "max_concurrent_threads_per_session": config.max_concurrent_threads_per_session,
        "max_parallel_readonly": config.max_parallel_readonly,
        "result_contract_required": role.result_contract_required,
        "resolved_model_policy": config.resolved_model_policies.get(&role.token),
        "write_enabled": false,
        "external_publish_enabled": false,
    })
}

fn role_definition_summary(role: &SubagentRoleDefinition) -> Value {
    json!({
        "role": role.token,
        "role_family": role.family,
        "default_scope": role.default_scope,
        "default_permission_profile": role.default_permission_profile,
        "allowed_permission_profiles": role.allowed_permission_profiles,
        "result_contract_required": role.result_contract_required,
        "model_policy": role.model_policy,
        "tool_policy": role.tool_policy,
    })
}

fn subagent_timeout_policy(budget_summary: &Value) -> Value {
    let runtime_deadline_ms = budget_summary
        .get("runtime_deadline_ms")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0);
    json!({
        "schema_version": 2,
        "policy": if runtime_deadline_ms.is_some() {
            "explicit_runtime_deadline"
        } else {
            "no_operation_deadline"
        },
        "runtime_deadline_ms": runtime_deadline_ms,
        "runtime_deadline_source": if budget_summary
            .get("legacy_timeout_key_used")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "legacy_budget.timeout_ms"
        } else if runtime_deadline_ms.is_some() {
            "budget.runtime_deadline_ms"
        } else {
            "none"
        },
        "join_wait_ms": budget_summary.get("join_wait_ms").and_then(Value::as_u64),
        "join_wait_expires_child": false,
        "terminal_status_on_deadline": "timed_out",
    })
}

fn subagent_cancellation_policy(timeout_policy: &Value) -> Value {
    json!({
        "schema_version": 2,
        "cancellable": true,
        "cancel_status": "cancelled",
        "cancel_scope": "child_run",
        "parent_failure_policy": "isolate_optional_child_failure",
        "timeout_policy_ref": timeout_policy.get("policy").and_then(Value::as_str),
    })
}

fn context_slice_summary(context_slice: Option<&Value>) -> Value {
    let Some(context_slice) = context_slice.and_then(Value::as_object) else {
        return json!({
            "present": false,
        });
    };
    let refs = context_refs_from_context_slice(Some(&Value::Object(context_slice.clone())))
        .unwrap_or_default();
    json!({
        "present": true,
        "ref_count": refs.len(),
        "refs": safe_context_refs(&refs),
        "max_context_chars": context_slice.get("max_context_chars").and_then(Value::as_u64),
    })
}

fn child_request_envelope(
    child_run_id: &str,
    role: &SubagentRoleDefinition,
    context_ref_count: usize,
    allowed_capability_count: usize,
    budget: Option<&Value>,
    config: &SubagentRuntimeConfig,
    state: &str,
) -> Value {
    let budget_summary = subagent_budget_summary(budget, config);
    let timeout_policy = subagent_timeout_policy(&budget_summary);
    json!({
        "schema_version": 1,
        "request_ref": child_run_id,
        "role": role.token,
        "role_metadata": role_metadata_summary(role, config),
        "runtime_config": config.trace_summary(),
        "state": state,
        "execution_mode": "inline_readonly_child_run",
        "context_ref_count": context_ref_count,
        "allowed_capability_count": allowed_capability_count,
        "budget": budget_summary,
        "timeout_policy": timeout_policy,
        "cancellation_policy": subagent_cancellation_policy(&timeout_policy),
        "write_enabled": false,
        "external_publish_enabled": false,
        "failure_isolated": true,
    })
}

fn result_contract_summary(result_contract: Option<&Value>) -> Value {
    match result_contract {
        Some(Value::String(token)) => json!({
            "present": true,
            "kind": "token",
            "token": machine_ref_or_empty(token.trim()),
        }),
        Some(Value::Object(map)) => {
            let keys = map
                .keys()
                .take(MAX_SUBAGENT_RESULT_CONTRACT_KEYS)
                .map(|key| {
                    json!({
                        "key": machine_ref_or_empty(key),
                    })
                })
                .collect::<Vec<_>>();
            json!({
                "present": true,
                "kind": "object",
                "key_count": map.len(),
                "keys": keys,
            })
        }
        Some(_) => json!({
            "present": true,
            "kind": "unsupported",
        }),
        None => json!({
            "present": false,
        }),
    }
}

fn machine_ref_or_empty(value: &str) -> &str {
    if value
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | ':' | '.' | '/' | '#'))
    {
        value
    } else {
        ""
    }
}

#[cfg(test)]
#[path = "subagent_runtime_tests.rs"]
mod tests;
