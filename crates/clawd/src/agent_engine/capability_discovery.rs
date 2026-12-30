use serde_json::{json, Value};
use std::collections::BTreeSet;

use super::{
    register_failed_step_output, register_step_output, ActionLoopDecision, AppState, ClaimedTask,
    LoopState,
};

pub(super) use crate::capability_map::loader_contract::LOADER_TOOL as RUNTIME_CAPABILITY_LOADER_TOOL;

const REGISTRY_SCOPE_PREFIX: &str = "registry.";
const MCP_SCOPE_PREFIX: &str = "mcp_capability.";

pub(super) fn is_capability_group_token(token: &str) -> bool {
    is_machine_token(token, 64)
}

fn is_capability_scope_token(token: &str) -> bool {
    is_machine_token(token, 256)
        && (token
            .strip_prefix(REGISTRY_SCOPE_PREFIX)
            .is_some_and(is_capability_group_token)
            || token
                .strip_prefix(MCP_SCOPE_PREFIX)
                .is_some_and(|value| is_machine_token(value, 192)))
}

fn is_machine_token(token: &str, max_len: usize) -> bool {
    !token.is_empty()
        && token.len() <= max_len
        && token
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
}

pub(super) fn handle_capability_group_load(
    state: &AppState,
    task: &ClaimedTask,
    loop_state: &mut LoopState,
    args: &Value,
    fingerprint: &str,
    global_step: usize,
    step_in_round: usize,
    executed_actions: &mut usize,
) -> Result<ActionLoopDecision, String> {
    if args.get("op").and_then(Value::as_str) == Some("search") {
        let Some(query) = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|query| !query.is_empty())
        else {
            return record_loader_failure(
                loop_state,
                json!({"error_code": "capability_catalog_search_query_missing"}),
                args,
                fingerprint,
                global_step,
                step_in_round,
                executed_actions,
            );
        };
        let mut output = super::capability_catalog::search_page(
            state,
            task,
            query,
            super::source_scope::SEARCH_LIMIT,
        );
        if let Some(top) = args.get("expand_top") {
            let Some(limit) = top.as_u64().filter(|limit| (1..=3).contains(limit)) else {
                return record_loader_failure(
                    loop_state,
                    json!({"error_code":"capability_catalog_expand_top_invalid"}),
                    args,
                    fingerprint,
                    global_step,
                    step_in_round,
                    executed_actions,
                );
            };
            let references = output["matches"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|entry| entry["auto_expand"] == true)
                .take(limit as usize)
                .filter_map(|entry| entry["capability_ref"].as_str().map(str::to_owned))
                .collect::<Vec<_>>();
            if !references.is_empty() {
                match super::capability_catalog::expand_catalog(state, task, &references) {
                    Ok((contracts, groups)) => {
                        let evicted_scopes = activate_registry_groups(loop_state, &groups);
                        output["contracts"] = contracts["contracts"].clone();
                        output["loaded_groups"] = json!(groups);
                        output["evicted_scopes"] = json!(evicted_scopes);
                        output["active_scopes"] = json!(loop_state.active_capability_scopes);
                        output["next_action"] = json!("replan_with_expanded_contracts");
                    }
                    Err(error) => {
                        return record_loader_failure(
                            loop_state,
                            structured_loader_error(&error),
                            args,
                            fingerprint,
                            global_step,
                            step_in_round,
                            executed_actions,
                        )
                    }
                }
            }
        }
        return record_catalog_observation(
            loop_state,
            output,
            fingerprint,
            global_step,
            step_in_round,
            executed_actions,
            "capability_catalog_searched",
        );
    }
    if args.get("op").and_then(Value::as_str) == Some("expand") {
        let references = args
            .get("capability_refs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect::<Vec<_>>();
        let (mut output, groups) =
            match super::capability_catalog::expand_catalog(state, task, &references) {
                Ok(expanded) => expanded,
                Err(error) => {
                    return record_loader_failure(
                        loop_state,
                        structured_loader_error(&error),
                        args,
                        fingerprint,
                        global_step,
                        step_in_round,
                        executed_actions,
                    );
                }
            };
        let evicted_scopes = activate_registry_groups(loop_state, &groups);
        if let Some(object) = output.as_object_mut() {
            object.insert("loaded_groups".to_string(), json!(groups));
            object.insert("evicted_scopes".to_string(), json!(evicted_scopes));
            object.insert(
                "active_scopes".to_string(),
                json!(loop_state.active_capability_scopes),
            );
            object.insert(
                "next_action".to_string(),
                json!("replan_with_expanded_contracts"),
            );
        }
        return record_catalog_observation(
            loop_state,
            output,
            fingerprint,
            global_step,
            step_in_round,
            executed_actions,
            "capability_contracts_expanded",
        );
    }
    let groups = match parse_requested_groups(args) {
        Ok(groups) => groups,
        Err(error_code) => {
            return record_loader_failure(
                loop_state,
                json!({"error_code": error_code}),
                args,
                fingerprint,
                global_step,
                step_in_round,
                executed_actions,
            );
        }
    };
    let loadable = crate::capability_map::planner_loadable_capability_group_members_for_task(
        state,
        task,
        &loop_state.loaded_capability_skills,
    );
    let authorized = crate::capability_map::planner_loadable_capability_group_members_for_task(
        state,
        task,
        &BTreeSet::new(),
    );
    let invalid = groups
        .iter()
        .filter(|group| !loadable.contains_key(*group) && !authorized.contains_key(*group))
        .cloned()
        .collect::<Vec<_>>();
    if !invalid.is_empty() {
        let valid_requested_groups = groups
            .iter()
            .filter(|group| loadable.contains_key(*group) || authorized.contains_key(*group))
            .cloned()
            .collect::<Vec<_>>();
        return record_loader_failure(
            loop_state,
            json!({
                "error_code": "capability_group_not_loadable",
                "invalid_groups": invalid,
                "valid_requested_groups": valid_requested_groups,
            }),
            args,
            fingerprint,
            global_step,
            step_in_round,
            executed_actions,
        );
    }

    let resolved_skills = groups
        .iter()
        .flat_map(|group| authorized.get(group).into_iter().flatten().cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();

    if let Some(namespace) = args.get("exclusive_namespace") {
        let scope =
            super::source_scope::SourceScope::new(state, task, &resolved_skills, namespace)?;
        if loop_state
            .source_scope
            .as_ref()
            .is_some_and(|s| *s != scope)
        {
            return Err("source_scope_change_denied".to_string());
        }
        loop_state.source_scope = Some(scope);
    }
    let evicted_scopes = activate_registry_groups(loop_state, &resolved_skills);
    let mut expanded = crate::capability_map::planner_disclosed_native_capability_groups_for_task(
        state,
        task,
        &loop_state.loaded_capability_skills,
    );
    if let Some(scope) = &loop_state.source_scope {
        scope.filter_groups(state, task, &mut expanded);
    }
    let loaded_capabilities = expanded
        .iter()
        .filter(|group| resolved_skills.contains(&group.skill_name))
        .flat_map(|group| group.capability_names.iter().cloned())
        .collect::<Vec<_>>();
    let output = json!({
        "schema_version": 1,
        "status": "ok",
        "requested_groups": groups,
        "source_scope":loop_state.source_scope,
        "loaded_groups": resolved_skills,
        "loaded_capabilities": loaded_capabilities,
        "evicted_scopes": evicted_scopes,
        "active_scopes": loop_state.active_capability_scopes,
        "next_action": "replan_with_loaded_capabilities",
    })
    .to_string();
    crate::append_subtask_result(
        &mut loop_state.subtask_results,
        global_step,
        RUNTIME_CAPABILITY_LOADER_TOOL,
        true,
        &output,
    );
    register_step_output(
        loop_state,
        global_step,
        step_in_round,
        RUNTIME_CAPABILITY_LOADER_TOOL,
        &output,
    );
    loop_state
        .executed_step_results
        .push(crate::executor::StepExecutionResult {
            step_id: format!("step_{global_step}"),
            skill: RUNTIME_CAPABILITY_LOADER_TOOL.to_string(),
            status: crate::executor::StepExecutionStatus::Ok,
            output: Some(output),
            error: None,
            started_at: 0,
            finished_at: 0,
        });
    loop_state.history_compact.push(format!(
        "round={} step={} capability_groups_loaded={} active_scopes={}",
        loop_state.round_no,
        step_in_round,
        resolved_skills.join(","),
        loop_state.active_capability_scopes.join(",")
    ));
    *loop_state
        .successful_action_fingerprints
        .entry(fingerprint.to_string())
        .or_insert(0) += 1;
    loop_state.tool_calls_total += 1;
    loop_state.total_steps_executed += 1;
    *executed_actions += 1;
    Ok(ActionLoopDecision::StopRound(
        "capability_groups_loaded".to_string(),
    ))
}

fn structured_loader_error(error: &str) -> Value {
    serde_json::from_str::<Value>(error)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({"error_code": error}))
}

fn record_loader_failure(
    loop_state: &mut LoopState,
    details: Value,
    args: &Value,
    fingerprint: &str,
    global_step: usize,
    step_in_round: usize,
    executed_actions: &mut usize,
) -> Result<ActionLoopDecision, String> {
    let mut observation = details.as_object().cloned().unwrap_or_default();
    observation.insert("schema_version".to_string(), json!(1));
    observation.insert("owner_layer".to_string(), json!("agent_loop"));
    observation.insert(
        "observation_kind".to_string(),
        json!("capability_loader_result"),
    );
    observation.insert("status".to_string(), json!("error"));
    observation.insert(
        "source_tool".to_string(),
        json!(RUNTIME_CAPABILITY_LOADER_TOOL),
    );
    observation.insert("retryable".to_string(), json!(true));
    observation.insert(
        "next_action".to_string(),
        json!("replan_from_capability_loader_observation"),
    );
    let observation = Value::Object(observation);
    let output = observation.to_string();
    let error_code = observation
        .get("error_code")
        .and_then(Value::as_str)
        .unwrap_or("capability_loader_contract_error")
        .to_string();

    loop_state.task_observations.push(observation);
    crate::append_subtask_result(
        &mut loop_state.subtask_results,
        global_step,
        RUNTIME_CAPABILITY_LOADER_TOOL,
        false,
        &output,
    );
    register_failed_step_output(
        loop_state,
        global_step,
        step_in_round,
        RUNTIME_CAPABILITY_LOADER_TOOL,
        RUNTIME_CAPABILITY_LOADER_TOOL,
        &output,
    );
    super::attempt_ledger::record_attempt_with_retry_instruction(
        loop_state,
        RUNTIME_CAPABILITY_LOADER_TOOL,
        &args.to_string(),
        crate::executor::StepExecutionStatus::Error,
        &output,
        Some(&error_code),
        &error_code,
        Some("replan_from_capability_loader_observation"),
    );
    loop_state
        .executed_step_results
        .push(crate::executor::StepExecutionResult {
            step_id: format!("step_{global_step}"),
            skill: RUNTIME_CAPABILITY_LOADER_TOOL.to_string(),
            status: crate::executor::StepExecutionStatus::Error,
            output: None,
            error: Some(output),
            started_at: 0,
            finished_at: 0,
        });
    loop_state.history_compact.push(format!(
        "round={} step={} capability_loader_error={error_code}",
        loop_state.round_no, step_in_round
    ));
    *loop_state
        .failed_action_fingerprints
        .entry(fingerprint.to_string())
        .or_insert(0) += 1;
    loop_state.tool_calls_total += 1;
    loop_state.total_steps_executed += 1;
    *executed_actions += 1;

    Ok(ActionLoopDecision::StopRound(
        "recoverable_failure_continue_round".to_string(),
    ))
}

// Keep a short index of earlier lookups from the current discovery sequence.
// The newest result is already present in full. Do not import raw tool prose,
// credential fields, arbitrary nested data or results from another input.
pub(super) fn previous_searches(state: &LoopState) -> Option<Value> {
    if state.source_scope.is_some() || state.conversation_input_revision > 1 {
        return None;
    }
    let mut steps = state.executed_step_results.iter().rev();
    let latest = steps.next()?;
    if latest.skill != RUNTIME_CAPABILITY_LOADER_TOOL
        || !latest.is_ok()
        || latest.output.as_deref()? != state.last_output.as_deref()?
    {
        return None;
    }
    let mut previous = Vec::new();
    // Keep this navigation hint no larger than the latest search. It is
    // optional and never replaces the canonical journal or ledger.
    let mut remaining =
        crate::token_estimator::estimate_generic_tokens(latest.output.as_deref()?).provider_tokens;
    for step in steps {
        if step.skill != RUNTIME_CAPABILITY_LOADER_TOOL || !step.is_ok() {
            break;
        }
        let Some(row) = step
            .output
            .as_deref()
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
        else {
            break;
        };
        if row["catalog_kind"] != "authorized_capability_search"
            || row["catalog_preflight"]["scope"] != "task_authorized_catalog"
        {
            break;
        }
        let Some(query) = row["query"].as_str().filter(|q| q.len() <= 256) else {
            break;
        };
        let candidates = row["matches"]
            .as_array()?
            .iter()
            .filter(|entry| entry["auto_expand"] == true)
            .filter_map(|entry| entry["capability_ref"].as_str())
            .filter(|name| name.len() <= 256)
            .collect::<Vec<_>>();
        let hint = json!({
            "step_id":step.step_id, "query":query, "candidate_refs":candidates,
            "capability_status":row["catalog_preflight"]["capability_status"],
            "reason_code":row["catalog_preflight"]["reason_code"],
        });
        let cost =
            crate::token_estimator::estimate_generic_tokens(&hint.to_string()).provider_tokens;
        let Some(rest) = remaining.checked_sub(cost) else {
            break;
        };
        remaining = rest;
        previous.push(hint);
    }
    (!previous.is_empty()).then(|| json!({"schema_version":1,"complete":false,"recent":previous}))
}

fn record_catalog_observation(
    loop_state: &mut LoopState,
    output: Value,
    fingerprint: &str,
    global_step: usize,
    step_in_round: usize,
    executed_actions: &mut usize,
    stop_signal: &'static str,
) -> Result<ActionLoopDecision, String> {
    let output = output.to_string();
    crate::append_subtask_result(
        &mut loop_state.subtask_results,
        global_step,
        RUNTIME_CAPABILITY_LOADER_TOOL,
        true,
        &output,
    );
    register_step_output(
        loop_state,
        global_step,
        step_in_round,
        RUNTIME_CAPABILITY_LOADER_TOOL,
        &output,
    );
    loop_state
        .executed_step_results
        .push(crate::executor::StepExecutionResult {
            step_id: format!("step_{global_step}"),
            skill: RUNTIME_CAPABILITY_LOADER_TOOL.to_string(),
            status: crate::executor::StepExecutionStatus::Ok,
            output: Some(output),
            error: None,
            started_at: 0,
            finished_at: 0,
        });
    *loop_state
        .successful_action_fingerprints
        .entry(fingerprint.to_string())
        .or_insert(0) += 1;
    loop_state.tool_calls_total += 1;
    loop_state.total_steps_executed += 1;
    *executed_actions += 1;
    Ok(ActionLoopDecision::StopRound(stop_signal.to_string()))
}

pub(super) fn activate_mcp_search_results(
    state: &AppState,
    task: &ClaimedTask,
    loop_state: &mut LoopState,
    structured_extra: Option<&Value>,
) -> Vec<String> {
    let scope = crate::capability_map::TaskMcpScope::resolve(state, task);
    let capabilities = structured_extra
        .and_then(|value| value.pointer("/mcp_result/structured_content/tools"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|tool| tool.get("capability").and_then(Value::as_str))
        .map(str::trim)
        .filter(|capability| {
            *capability != crate::mcp_runtime::MCP_CATALOG_SEARCH_CAPABILITY
                && is_machine_token(capability, 192)
                && scope.allows(capability)
                && state.mcp_tool(capability).is_some()
        })
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    if capabilities.is_empty() {
        return Vec::new();
    }
    let evicted_scopes = activate_mcp_capabilities(loop_state, &capabilities);
    loop_state.task_observations.push(json!({
        "observation_kind": "capability_scope_update",
        "owner_layer": "agent_runtime",
        "source": "mcp_catalog_search",
        "loaded_capabilities": capabilities,
        "evicted_scopes": evicted_scopes,
        "active_scopes": loop_state.active_capability_scopes,
    }));
    capabilities
}

pub(super) fn restore_capability_scope_state(
    loop_state: &mut LoopState,
    active_scopes: Vec<String>,
    legacy_loaded_skills: Vec<String>,
    loaded_mcp_capabilities: Vec<String>,
) {
    loop_state.active_capability_scopes.clear();
    loop_state.loaded_capability_skills.clear();
    loop_state.loaded_mcp_capabilities.clear();
    let scopes = if active_scopes.is_empty() {
        legacy_loaded_skills
            .into_iter()
            .filter(|token| is_capability_group_token(token))
            .map(|token| format!("{REGISTRY_SCOPE_PREFIX}{token}"))
            .chain(
                loaded_mcp_capabilities
                    .into_iter()
                    .filter(|token| is_machine_token(token, 192))
                    .map(|token| format!("{MCP_SCOPE_PREFIX}{token}")),
            )
            .collect::<Vec<_>>()
    } else {
        active_scopes
    };
    for scope in scopes
        .into_iter()
        .filter(|scope| is_capability_scope_token(scope))
    {
        touch_scope(loop_state, scope);
    }
}

fn activate_registry_groups(loop_state: &mut LoopState, groups: &[String]) -> Vec<String> {
    synchronize_active_scopes(loop_state);
    let mut evicted = Vec::new();
    for group in groups {
        evicted.extend(touch_scope(
            loop_state,
            format!("{REGISTRY_SCOPE_PREFIX}{group}"),
        ));
    }
    evicted
}

fn activate_mcp_capabilities(loop_state: &mut LoopState, capabilities: &[String]) -> Vec<String> {
    synchronize_active_scopes(loop_state);
    let mut evicted = Vec::new();
    for capability in capabilities {
        evicted.extend(touch_scope(
            loop_state,
            format!("{MCP_SCOPE_PREFIX}{capability}"),
        ));
    }
    evicted
}

fn synchronize_active_scopes(loop_state: &mut LoopState) {
    let registry_scopes = loop_state
        .loaded_capability_skills
        .iter()
        .map(|group| format!("{REGISTRY_SCOPE_PREFIX}{group}"))
        .collect::<Vec<_>>();
    let mcp_scopes = loop_state
        .loaded_mcp_capabilities
        .iter()
        .map(|capability| format!("{MCP_SCOPE_PREFIX}{capability}"))
        .collect::<Vec<_>>();
    for scope in registry_scopes.into_iter().chain(mcp_scopes) {
        if !loop_state.active_capability_scopes.contains(&scope) {
            touch_scope(loop_state, scope);
        }
    }
}

fn touch_scope(loop_state: &mut LoopState, scope: String) -> Vec<String> {
    loop_state
        .active_capability_scopes
        .retain(|existing| existing != &scope);
    loop_state.active_capability_scopes.push(scope);
    rebuild_scope_membership(loop_state);
    Vec::new()
}

fn rebuild_scope_membership(loop_state: &mut LoopState) {
    loop_state.loaded_capability_skills.clear();
    loop_state.loaded_mcp_capabilities.clear();
    for scope in &loop_state.active_capability_scopes {
        if let Some(group) = scope.strip_prefix(REGISTRY_SCOPE_PREFIX) {
            loop_state
                .loaded_capability_skills
                .insert(group.to_string());
        } else if let Some(capability) = scope.strip_prefix(MCP_SCOPE_PREFIX) {
            loop_state
                .loaded_mcp_capabilities
                .insert(capability.to_string());
        }
    }
}

fn parse_requested_groups(args: &Value) -> Result<Vec<String>, String> {
    let groups = args
        .get("groups")
        .and_then(Value::as_array)
        .ok_or_else(|| "capability_group_load_groups_missing".to_string())?;
    if groups.is_empty() {
        return Err("capability_group_load_count_invalid".to_string());
    }
    let mut normalized = BTreeSet::new();
    for group in groups {
        let group = group
            .as_str()
            .map(str::trim)
            .filter(|token| is_capability_group_token(token))
            .ok_or_else(|| "capability_group_load_token_invalid".to_string())?;
        normalized.insert(group.to_string());
    }
    Ok(normalized.into_iter().collect())
}

#[cfg(test)]
#[path = "capability_discovery_tests.rs"]
mod tests;
