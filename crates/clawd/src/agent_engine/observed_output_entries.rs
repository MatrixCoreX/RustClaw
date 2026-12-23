use super::*;

const MAX_GENERIC_CAPABILITY_OBSERVATION_CHARS: usize = 24 * 1024;
const MAX_EXPLICIT_MODEL_OBSERVATION_DEPTH: usize = 12;

pub(super) fn observed_error_step_body(
    step: &crate::executor::StepExecutionResult,
    body: &str,
) -> Option<String> {
    if crate::skills::parse_structured_skill_error(body).is_none()
        && !crate::skills::is_observable_run_cmd_error(&step.skill, body)
        && !crate::skills::is_recoverable_skill_error(&step.skill, body)
    {
        return None;
    }
    let observation = crate::skills::skill_error_machine_observation(&step.skill, body)
        .unwrap_or_else(|| body.trim().to_string());
    let sanitized = crate::visible_text::sanitize_user_visible_text(&observation);
    (!sanitized.trim().is_empty()).then(|| {
        [
            "execution_status:error".to_string(),
            format!("error_observation:{}", sanitized.trim()),
        ]
        .join("\n")
    })
}

pub(super) fn observed_step_body(step: &crate::executor::StepExecutionResult) -> Option<String> {
    let body = if step.is_ok() {
        step.output.as_deref()
    } else {
        step.error.as_deref().or(step.output.as_deref())
    }
    .map(str::trim)
    .filter(|text| !text.is_empty())?;
    if !step.is_ok() {
        return observed_error_step_body(step, body);
    }
    if let Some(observation) = explicit_model_observation_body(body) {
        let sanitized = crate::visible_text::sanitize_user_visible_text(&observation);
        return (!sanitized.trim().is_empty()).then_some(sanitized);
    }
    if let Some(normalized) = structured_observed_body(&step.skill, body) {
        let sanitized = crate::visible_text::sanitize_user_visible_text(&normalized);
        return (!sanitized.trim().is_empty()).then_some(sanitized);
    }
    if let Some(normalized) = system_basic_structured_doc_observed_body(&step.skill, body) {
        let sanitized = crate::visible_text::sanitize_user_visible_text(&normalized);
        return (!sanitized.trim().is_empty()).then_some(sanitized);
    }
    if step.skill == "run_cmd" && run_cmd_body_allows_command_output_observation(body) {
        let observation =
            command_result_observation(&step.skill, body).unwrap_or_else(|| body.to_string());
        let sanitized = crate::visible_text::sanitize_user_visible_text(&observation);
        return (!sanitized.trim().is_empty())
            .then(|| format!("command_output:\n{}", sanitized.trim()));
    }
    if crate::finalize::classify_observed_content_status(body)
        != crate::finalize::ObservedContentStatus::ContentAvailable
    {
        return None;
    }
    let sanitized = crate::visible_text::sanitize_user_visible_text(body);
    (!sanitized.trim().is_empty()).then_some(sanitized)
}

fn command_result_observation(expected_source: &str, body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    if value.get("source")?.as_str()? != expected_source
        || value.get("schema_version")?.as_u64()? != 1
    {
        return None;
    }
    let output = value.get("command_output")?.as_str()?;
    let exit_code = value.get("exit_code")?;
    if !exit_code.is_null() && exit_code.as_i64().is_none() {
        return None;
    }
    // Keep execution facts ahead of output; echoed input must not consume the evidence budget.
    let metadata = serde_json::json!({
        "schema_version": 1,
        "source": expected_source,
        "exit_code": exit_code,
        "complete": value.get("complete").and_then(serde_json::Value::as_bool),
        "output_truncated": value.get("output_truncated").and_then(serde_json::Value::as_bool),
    });
    Some(format!("execution_metadata={metadata}\n{output}"))
}

#[cfg(test)]
#[path = "observed_output_entries_source_tests.rs"]
mod source_tests;

#[cfg(test)]
#[path = "observed_output_entries_history_tests.rs"]
mod history_tests;

pub(super) fn observed_step_entry(step: &crate::executor::StepExecutionResult) -> Option<String> {
    let output = observed_step_body(step)?;
    let allows_artifact_filter_bypass =
        normalized_structured_observed_fact_allows_artifact_filter_bypass(&step.skill, &output);
    if !allows_artifact_filter_bypass
        && (crate::finalize::looks_like_planner_artifact(&output)
            || crate::finalize::looks_like_internal_trace_artifact(&output))
    {
        return None;
    }
    Some(format!(
        "### {} skill({})\n{}",
        step.step_id,
        step.skill,
        trim_for_observed_prompt(
            &output,
            if step_has_explicit_model_observation(step) {
                MAX_GENERIC_CAPABILITY_OBSERVATION_CHARS
            } else {
                1800
            }
        )
    ))
}

pub(in crate::agent_engine) fn latest_structured_capability_observation(
    loop_state: &LoopState,
) -> Option<String> {
    loop_state
        .capability_results
        .iter()
        .rev()
        .find_map(|result| {
            if result.status != claw_core::capability_result::CapabilityResultStatus::Ok {
                return None;
            }
            structured_capability_observation(result)
        })
}

pub(in crate::agent_engine) fn structured_capability_observation(
    result: &claw_core::capability_result::CapabilityResultEnvelope,
) -> Option<String> {
    let normalized = (result.status == claw_core::capability_result::CapabilityResultStatus::Ok)
        .then(|| structured_observed_body(&result.capability, &result.data.to_string()))
        .flatten()
        .or_else(|| generic_capability_observation(result))?;
    let sanitized = crate::visible_text::sanitize_user_visible_text(&normalized);
    (!sanitized.trim().is_empty()).then_some(sanitized)
}

fn generic_capability_observation(
    result: &claw_core::capability_result::CapabilityResultEnvelope,
) -> Option<String> {
    let explicit = crate::capability_result::explicit_model_observation(&result.data);
    let mut data = explicit
        .map(|observation| {
            serde_json::json!({
                "model_observation": compact_capability_observation_value(
                    observation, 0, MAX_EXPLICIT_MODEL_OBSERVATION_DEPTH,
                ),
            })
        })
        .unwrap_or_else(|| compact_capability_observation_value(&result.data, 0, 6));
    replace_bound_artifact_paths_with_refs(&mut data, result);
    let projection = serde_json::json!({
        "schema_version": 1,
        "capability": &result.capability,
        "action": &result.action,
        "status": &result.status,
        "error": &result.error,
        "artifact_bindings": planner_artifact_bindings(result),
        "artifact_binding_summary": planner_artifact_binding_summary(result),
        "machine_continuation": planner_machine_continuation(result),
        "data": data,
        "effect": &result.effect,
        "verification": compact_capability_observation_value(&result.verification, 0, 6),
    });
    let (mut projection, referenced) = if explicit.is_none() {
        crate::prompt_projection::project_capability_evidence_from_source(
            projection,
            &serde_json::json!({"data":&result.data}),
        )
    } else {
        (projection, false)
    };
    if referenced {
        projection["field_reference_contract"] =
            serde_json::json!(crate::prompt_projection::REFERENCE_CONTRACT);
    }
    let serialized = serde_json::to_string(&projection).ok()?;
    let serialized = if serialized.chars().count() <= MAX_GENERIC_CAPABILITY_OBSERVATION_CHARS {
        serialized
    } else {
        // Preserve delivery identities and continuation bindings before raw
        // provider previews. A large diagnostic body must not erase artifacts.
        let mut reduced = serde_json::json!({
            "schema_version": 1, "capability": &result.capability,
            "action": &result.action, "status": &result.status,
            "artifact_bindings": planner_artifact_bindings(result),
            "artifact_binding_summary": planner_artifact_binding_summary(result),
            "machine_continuation": planner_machine_continuation(result),
            "data": {"truncated":true,"original_chars":serialized.chars().count(),"preview":""},
            "effect": &result.effect,
        });
        if reduced["machine_continuation"].to_string().chars().count() > 4096 {
            reduced["machine_continuation"] = serde_json::Value::Null;
            reduced["machine_continuation_truncated"] = serde_json::json!(true);
        }
        while reduced.to_string().chars().count() > MAX_GENERIC_CAPABILITY_OBSERVATION_CHARS {
            if reduced["artifact_bindings"]
                .as_array_mut()
                .is_some_and(|items| items.pop().is_some())
            {
                reduced["artifact_binding_summary"]["complete"] = serde_json::json!(false);
                reduced["artifact_binding_summary"]["returned_count"] =
                    serde_json::json!(reduced["artifact_bindings"].as_array().map_or(0, Vec::len));
            } else {
                reduced["machine_continuation"] = serde_json::Value::Null;
                reduced["machine_continuation_truncated"] = serde_json::json!(true);
                break;
            }
        }
        let available = MAX_GENERIC_CAPABILITY_OBSERVATION_CHARS
            .saturating_sub(reduced.to_string().chars().count())
            .saturating_sub(64);
        let mut preview = serialized
            .chars()
            .take(available.min(8_000))
            .collect::<String>();
        loop {
            reduced["data"]["preview"] = serde_json::json!(preview);
            let value = reduced.to_string();
            if value.chars().count() <= MAX_GENERIC_CAPABILITY_OBSERVATION_CHARS
                || preview.is_empty()
            {
                break value;
            }
            preview = preview.chars().take(preview.chars().count() / 2).collect();
        }
    };
    Some(format!("capability_result_observation={serialized}"))
}

fn replace_bound_artifact_paths_with_refs(
    value: &mut serde_json::Value,
    result: &claw_core::capability_result::CapabilityResultEnvelope,
) {
    let bindings = result
        .artifacts
        .iter()
        .filter_map(|artifact| {
            Some((
                artifact.path.as_deref()?.trim(),
                artifact.artifact_ref.as_deref()?.trim(),
            ))
        })
        .filter(|(path, reference)| !path.is_empty() && !reference.is_empty())
        .collect::<Vec<_>>();
    if bindings.is_empty() {
        return;
    }
    replace_bound_artifact_paths(value, &bindings);
}

fn replace_bound_artifact_paths(value: &mut serde_json::Value, bindings: &[(&str, &str)]) {
    match value {
        serde_json::Value::Array(items) => {
            for item in items {
                replace_bound_artifact_paths(item, bindings);
            }
        }
        serde_json::Value::Object(object) => {
            for item in object.values_mut() {
                replace_bound_artifact_paths(item, bindings);
            }
        }
        serde_json::Value::String(text) => {
            for (path, reference) in bindings.iter().copied() {
                if text.contains(path) {
                    *text = text.replace(path, reference);
                }
            }
        }
        _ => {}
    }
}

fn planner_artifact_bindings(
    result: &claw_core::capability_result::CapabilityResultEnvelope,
) -> Vec<serde_json::Value> {
    result
        .artifacts
        .iter()
        .filter(|artifact| artifact.artifact_ref.is_some())
        .take(16)
        .filter_map(|artifact| {
            let artifact_ref = artifact.artifact_ref.as_deref()?;
            Some(serde_json::json!({
                "artifact_ref": artifact_ref,
                "artifact_role": artifact.artifact_role,
                "filename": artifact.filename,
                "media_type": artifact.media_type,
                "size_bytes": artifact.size_bytes,
                "sha256": artifact.sha256,
                "visibility": artifact.visibility,
                "owner_task_id": artifact.owner_task_id,
                "verification": artifact.metadata.get("host_file_integrity"),
            }))
        })
        .collect()
}

fn planner_artifact_binding_summary(
    result: &claw_core::capability_result::CapabilityResultEnvelope,
) -> serde_json::Value {
    let total = result
        .artifacts
        .iter()
        .filter(|artifact| artifact.artifact_ref.is_some())
        .count();
    serde_json::json!({"total_count":total,"returned_count":total.min(16),"complete":total<=16})
}

fn planner_machine_continuation(
    result: &claw_core::capability_result::CapabilityResultEnvelope,
) -> Option<serde_json::Value> {
    let policy = result
        .data
        .pointer("/extra/followup_policy")
        .or_else(|| result.data.pointer("/output/extra/followup_policy"))?
        .as_object()?;
    let mut binding = serde_json::Map::new();
    for key in [
        "capability",
        "input_field",
        "input_value_artifact_ref",
        "fallback_capability",
        "fallback_input_field",
        "fallback_input_value_artifact_ref",
        "next_action",
        "deliver_intermediate",
    ] {
        if let Some(value) = policy.get(key) {
            binding.insert(key.to_string(), value.clone());
        }
    }
    (!binding.is_empty()).then_some(serde_json::Value::Object(binding))
}

fn compact_capability_observation_value(
    value: &serde_json::Value,
    depth: usize,
    max_depth: usize,
) -> serde_json::Value {
    if depth >= max_depth {
        return serde_json::json!({"truncated": true, "reason": "depth_limit"});
    }
    match value {
        serde_json::Value::Object(object) => serde_json::Value::Object(
            object
                .iter()
                .take(48)
                .map(|(key, value)| {
                    (
                        key.clone(),
                        compact_capability_observation_value(value, depth + 1, max_depth),
                    )
                })
                .collect(),
        ),
        serde_json::Value::Array(items) => serde_json::Value::Array(
            items
                .iter()
                .take(64)
                .map(|value| compact_capability_observation_value(value, depth + 1, max_depth))
                .collect(),
        ),
        serde_json::Value::String(text) => {
            serde_json::Value::String(text.chars().take(8_000).collect())
        }
        _ => value.clone(),
    }
}

fn explicit_model_observation_body(body: &str) -> Option<String> {
    let value = serde_json::from_str::<serde_json::Value>(body).ok()?;
    project_model_observation(&value)
}

fn project_model_observation(value: &serde_json::Value) -> Option<String> {
    let observation = crate::capability_result::explicit_model_observation(value)?;
    serde_json::to_string(&compact_capability_observation_value(
        observation,
        0,
        MAX_EXPLICIT_MODEL_OBSERVATION_DEPTH,
    ))
    .ok()
}

fn step_has_explicit_model_observation(step: &crate::executor::StepExecutionResult) -> bool {
    step.output
        .as_deref()
        .and_then(|body| serde_json::from_str::<serde_json::Value>(body).ok())
        .as_ref()
        .and_then(crate::capability_result::explicit_model_observation)
        .is_some()
}

pub(super) fn normalized_structured_observed_fact_allows_artifact_filter_bypass(
    skill: &str,
    output: &str,
) -> bool {
    (matches!(skill, "fs_basic" | "system_basic") && output.trim_start().starts_with("read_range "))
        || (skill == "run_cmd" && output.trim_start().starts_with("command_output:\n"))
}

fn run_cmd_body_allows_command_output_observation(body: &str) -> bool {
    let trimmed = body.trim_start();
    if trimmed.is_empty()
        || trimmed.starts_with("[TOOL_CALL]")
        || trimmed.contains("<minimax:tool_call")
        || trimmed.contains("<invoke ")
        || crate::finalize::looks_like_internal_trace_artifact(trimmed)
    {
        return false;
    }
    if matches!(trimmed.as_bytes().first(), Some(b'{') | Some(b'['))
        && crate::finalize::looks_like_planner_artifact(trimmed)
    {
        return false;
    }
    true
}

pub(crate) fn finalization_observed_output_entries(
    state: &AppState,
    task: &ClaimedTask,
    loop_state: &LoopState,
) -> Result<Vec<String>, String> {
    if loop_state.capability_results.is_empty() {
        return Ok(observed_output_entries(loop_state));
    }
    let catalog = super::super::capability_result_synthesis::synthesis_evidence_catalog(
        state,
        task,
        &loop_state.capability_results,
    )?;
    let mut entries = latest_child_result_handoff(loop_state)
        .map(|handoff| format!("### subagent_structured_results\n{handoff}"))
        .into_iter()
        .collect::<Vec<_>>();
    entries.push(format!("canonical_capability_evidence={catalog}"));
    Ok(entries)
}

pub(in crate::agent_engine) fn latest_child_result_handoff(
    loop_state: &LoopState,
) -> Option<String> {
    let observation = loop_state.task_observations.iter().rev().find(|value| {
        value.get("owner_layer").and_then(serde_json::Value::as_str) == Some("subagent_runtime")
            && value.get("action").and_then(serde_json::Value::as_str)
                == Some("subagent_child_task_merge_reused")
            && value
                .get("schema_version")
                .and_then(serde_json::Value::as_u64)
                == Some(2)
    })?;
    // Project directly from the stored event. The graph can dwarf the handoff.
    project_model_observation(observation)
}

pub(in crate::agent_engine) fn observed_output_entries(loop_state: &LoopState) -> Vec<String> {
    let latest_listing_idx = loop_state
        .executed_step_results
        .iter()
        .enumerate()
        .rfind(|(_, step)| {
            is_observation_step_for_answer_synthesis(step)
                && step.skill == "list_dir"
                && observed_step_entry(step).is_some()
        })
        .map(|(idx, _)| idx);
    let mut selected_indices = latest_listing_idx.into_iter().collect::<Vec<_>>();
    let mut recent_non_listing = loop_state
        .executed_step_results
        .iter()
        .enumerate()
        .filter(|(_, step)| {
            is_observation_step_for_answer_synthesis(step)
                && step.skill != "list_dir"
                && observed_step_entry(step).is_some()
        })
        .map(|(idx, _)| idx)
        .collect::<Vec<_>>();
    recent_non_listing = retain_latest_observation_indices_by_supersede_key(
        &loop_state.executed_step_results,
        recent_non_listing,
    );
    if recent_non_listing.len() > 4 {
        recent_non_listing = recent_non_listing.split_off(recent_non_listing.len() - 4);
    }
    selected_indices.extend(recent_non_listing);
    selected_indices.sort_unstable();
    selected_indices.dedup();
    let mut entries = latest_child_result_handoff(loop_state)
        .map(|handoff| format!("### subagent_structured_results\n{handoff}"))
        .into_iter()
        .collect::<Vec<_>>();
    entries.extend(
        selected_indices
            .into_iter()
            .filter_map(|idx| observed_step_entry(&loop_state.executed_step_results[idx])),
    );
    entries
}

pub(super) fn compound_listing_content_delivery_guard_entry(
    loop_state: &LoopState,
    route: Option<&crate::IntentOutputContract>,
) -> Option<String> {
    let route = route?;
    if !route.requires_content_evidence || route.delivery_required {
        return None;
    }
    let names = latest_inventory_dir_names(loop_state)?;
    if names.is_empty() || !has_current_task_content_excerpt_observation(loop_state) {
        return None;
    }
    Some(format!(
        "### delivery_completeness_guard\ncurrent_task_observed_listing_names: {}\ncurrent_task_observed_content_excerpt: present\nIf the original request requires both listing/candidate delivery and synthesis, judgment, summary, or comparison, the final answer must include both components in the requested response shape.",
        names.join(", ")
    ))
}

pub(super) fn latest_inventory_dir_names(loop_state: &LoopState) -> Option<Vec<String>> {
    loop_state
        .executed_step_results
        .iter()
        .rev()
        .filter(|step| step.status == crate::executor::StepExecutionStatus::Ok)
        .filter_map(|step| step.output.as_deref())
        .filter_map(|output| serde_json::from_str::<serde_json::Value>(output.trim()).ok())
        .find_map(|value| inventory_dir_names(&value))
}

pub(super) fn has_current_task_content_excerpt_observation(loop_state: &LoopState) -> bool {
    loop_state
        .executed_step_results
        .iter()
        .filter(|step| step.status == crate::executor::StepExecutionStatus::Ok)
        .filter_map(|step| step.output.as_deref())
        .filter_map(|output| serde_json::from_str::<serde_json::Value>(output.trim()).ok())
        .any(|value| {
            matches!(
                value.get("action").and_then(|value| value.as_str()),
                Some("read_range" | "read_text_range")
            ) && value
                .get("excerpt")
                .or_else(|| value.get("content"))
                .and_then(|value| value.as_str())
                .map(str::trim)
                .is_some_and(|text| !text.is_empty())
        })
}

pub(super) fn retain_latest_observation_indices_by_supersede_key(
    steps: &[crate::executor::StepExecutionResult],
    indices: Vec<usize>,
) -> Vec<usize> {
    let mut seen = std::collections::HashSet::new();
    let mut kept = Vec::with_capacity(indices.len());
    for idx in indices.into_iter().rev() {
        let Some(step) = steps.get(idx) else {
            continue;
        };
        let Some(key) = observation_supersede_key(step) else {
            kept.push(idx);
            continue;
        };
        if seen.insert(key) {
            kept.push(idx);
        }
    }
    kept.reverse();
    kept
}

pub(super) fn observation_supersede_key(
    step: &crate::executor::StepExecutionResult,
) -> Option<String> {
    if !step.is_ok() {
        return None;
    }
    let body = step.output.as_deref()?.trim();
    if body.is_empty() {
        return None;
    }
    let value = serde_json::from_str::<serde_json::Value>(body).ok()?;
    let action = value
        .get("action")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let is_range_read = matches!(
        action,
        "read_range" | "read_text_range" | "read_file" | "parse_doc"
    );
    if !is_range_read {
        return None;
    }
    let path = value
        .get("resolved_path")
        .or_else(|| value.get("path"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())?;
    Some(format!(
        "file_content:{}:{path}",
        action_family_for_supersede(action)
    ))
}

pub(super) fn action_family_for_supersede(action: &str) -> &'static str {
    match action {
        "read_range" | "read_text_range" | "read_file" | "parse_doc" => "read_content",
        _ => "other",
    }
}

pub(super) fn is_observation_step_for_answer_synthesis(
    step: &crate::executor::StepExecutionResult,
) -> bool {
    !matches!(
        step.skill.as_str(),
        "respond" | "synthesize_answer" | "think" | "answer_verifier"
    )
}

pub(super) fn cross_turn_synthesis_allowed(agent_run_context: Option<&AgentRunContext>) -> bool {
    matches!(
        agent_run_context
            .and_then(|ctx| ctx.turn_analysis.as_ref())
            .and_then(|analysis| analysis.target_task_policy),
        Some(crate::turn_context::TargetTaskPolicy::ReuseActive)
    )
}

pub(super) fn recent_generated_output_from_user_request(user_request: &str) -> Option<String> {
    const MARKER: &str = "Most recent generated output:\n";
    let (_, tail) = user_request.split_once(MARKER)?;
    let stop_idx = [
        "\n\nContinuity rules:",
        "\n\nStructured task updates:",
        "\n\nNew user instruction:",
        "\n\n### SESSION_ALIAS_BINDINGS",
    ]
    .iter()
    .filter_map(|marker| tail.find(marker))
    .min()
    .unwrap_or(tail.len());
    let output = tail[..stop_idx].trim();
    if output.is_empty()
        || output == "<none>"
        || crate::finalize::looks_like_planner_artifact(output)
        || crate::finalize::looks_like_internal_trace_artifact(output)
    {
        return None;
    }
    let sanitized = crate::visible_text::sanitize_user_visible_text(output);
    (!sanitized.trim().is_empty()).then_some(sanitized)
}

pub(super) fn cross_turn_observed_output_entries(
    loop_state: &LoopState,
    agent_run_context: Option<&AgentRunContext>,
) -> Vec<String> {
    if !cross_turn_synthesis_allowed(agent_run_context) {
        return Vec::new();
    }

    if let Some(recent_output) = agent_run_context
        .and_then(|ctx| ctx.user_request.as_deref())
        .and_then(recent_generated_output_from_user_request)
    {
        return vec![format!(
            "### prior_turn_observed_output\n{}",
            trim_for_observed_prompt(&recent_output, 1800)
        )];
    }

    if let Some(cross_turn_context) = loop_state
        .output_vars
        .get("cross_turn_recent_execution_context")
        .map(String::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty() && *text != "<none>")
    {
        return vec![format!(
            "### prior_turn_execution_context\n{}",
            trim_for_observed_prompt(
                &crate::visible_text::sanitize_user_visible_text(cross_turn_context),
                1800
            )
        )];
    }

    Vec::new()
}

pub(crate) fn has_observed_answer_candidates(loop_state: &LoopState) -> bool {
    !loop_state.capability_results.is_empty() || !observed_output_entries(loop_state).is_empty()
}

#[cfg(test)]
#[path = "observed_output_entries_projection_tests.rs"]
mod projection_tests;
