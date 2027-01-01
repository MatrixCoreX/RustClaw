use super::planning_action_normalization::normalize_planned_actions;
use super::planning_actions::build_plan_result_with_notes;
use super::planning_parse::parse_single_plan_actions;
use super::planning_prompt::{
    build_incremental_plan_prompt, incremental_prompt_spec, round1_prompt_spec, runtime_os_label,
    runtime_shell_label,
};
use super::planning_repair::repair_plan_actions;
use claw_core::model_turn::{
    ModelMessage, ModelRole, ModelToolCall, ModelToolChoice, ModelToolDefinition, ModelTurnRequest,
    ModelTurnResponse,
};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use tracing::{info, warn};

use super::{
    attempt_ledger::build_attempt_ledger_compact, build_loop_history_compact,
    build_planner_skill_context, build_single_plan_prompt, build_turn_analysis_prompt_block,
    AgentLoopGuardPolicy, LoopState,
};
use crate::{llm_gateway, AgentAction, AppState, ClaimedTask, PlanKind, PlanResult};

use crate::capability_map::loader_contract::tool_definition as native_capability_loader_tool_definition;
#[path = "planning/context_length_recovery.rs"]
mod context_length_recovery;
use context_length_recovery::{apply_context_length_recovery, compact_text_to_token_budget};
#[path = "planning/child_native_argument_fields.rs"]
mod child_native_argument_fields;
#[path = "planning/execution_brief.rs"]
mod execution_brief;
#[path = "planning/native_capability_tools.rs"]
mod native_capability_tools;
#[path = "planning/context_sections.rs"]
mod context_sections;
#[path = "planning/native_context_index.rs"]
mod native_context_index;
#[path = "planning/native_ledger_projection.rs"]
mod native_ledger_projection;
use native_capability_tools::{
    native_capability_leaf_tool_name, native_capability_tool_definition,
    native_capability_tool_map, native_group_leaf_tool_name, native_group_tool_definitions,
};
#[path = "planning/native_capability_recovery.rs"]
mod native_capability_recovery;
use native_capability_recovery::{
    exact_schema_branch_for_call, normalize_empty_capability_loader_search,
    normalize_exact_capability_group_repair,
};
#[path = "planning/native_respond.rs"]
mod native_respond;
#[path = "planning/native_respond_repair.rs"]
mod native_respond_repair;
use native_respond::{
    action_from_native_respond_call, normalize_native_clarify_relation,
    preserve_native_respond_control_fields,
};
#[path = "planning/required_companion_capabilities.rs"]
mod required_companion_capabilities;
use required_companion_capabilities::{
    missing_required_companion_capabilities, required_companion_repair_context,
};

const NATIVE_ACTION_PROTOCOL_PROMPT_LOGICAL_PATH: &str = "prompts/native_action_protocol.md";
const NATIVE_TURN_CONTEXT_PROMPT_LOGICAL_PATH: &str = "prompts/native_turn_context.md";
const NATIVE_CALL_CAPABILITY_TOOL: &str = "call_capability";
const NATIVE_RESPOND_TOOL: &str = "respond";
pub(super) const NATIVE_CONTROL_ACTIVE_TURN_TOOL: &str = "control_active_turn";
const MAX_NATIVE_RESPONSE_ITEMS: usize = 64;
const MAX_NATIVE_RESPONSE_FIELDS: usize = 64;
const MAX_NATIVE_RESPONSE_SOURCE_PATH: usize = 160;
const MAX_NATIVE_TOOL_NAME_BYTES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
enum NativeRepairDecision {
    Retry { digest: String, new_evidence: bool },
    Stagnated { digest: String },
    BudgetExhausted,
}

#[derive(Debug)]
struct NativeRepairProgress {
    seen_digests: BTreeSet<String>,
    consecutive_stagnant: u32,
    stagnation_tolerance: u32,
    attempts: u64,
    max_repair_calls: u64,
}

impl NativeRepairProgress {
    fn from_loop_state(loop_state: &LoopState) -> Self {
        let (stagnation_tolerance, remaining) = loop_state
            .task_budget_slice
            .as_ref()
            .map(|slice| {
                (
                    slice.stagnation_tolerance.max(1),
                    slice.remaining_units().model_turns,
                )
            })
            .unwrap_or((2, u64::MAX));
        // Even distinct malformed turns must leave budget for actual work.
        // A single remaining turn can still repair a terminal answer.
        let repair_window = remaining.saturating_sub(u64::from(remaining > 1));
        let max_repair_calls = repair_window.min(u64::from(stagnation_tolerance) + 1);
        Self {
            seen_digests: BTreeSet::new(),
            consecutive_stagnant: 0,
            stagnation_tolerance,
            attempts: 0,
            max_repair_calls,
        }
    }

    fn observe(&mut self, error_code: &str, turn: &ModelTurnResponse) -> NativeRepairDecision {
        if self.attempts >= self.max_repair_calls {
            return NativeRepairDecision::BudgetExhausted;
        }
        let digest = native_repair_progress_digest(error_code, turn);
        self.attempts = self.attempts.saturating_add(1);
        let new_evidence = self.seen_digests.insert(digest.clone());
        if new_evidence {
            self.consecutive_stagnant = 0;
            NativeRepairDecision::Retry {
                digest,
                new_evidence: true,
            }
        } else {
            self.consecutive_stagnant = self.consecutive_stagnant.saturating_add(1);
            if self.consecutive_stagnant > self.stagnation_tolerance {
                NativeRepairDecision::Stagnated { digest }
            } else {
                NativeRepairDecision::Retry {
                    digest,
                    new_evidence: false,
                }
            }
        }
    }
}

fn native_repair_progress_digest(error_code: &str, turn: &ModelTurnResponse) -> String {
    // Rewriting the answer or changing the claimed count does not resolve the
    // same shape violation. Preserve all calls and their arguments for mixed turns.
    if let [call] = turn.tool_calls.as_slice() {
        if let Some(issue) = native_respond_repair::count_mismatch(error_code, call) {
            let key = json!([error_code, issue["shape"]]);
            return format!("sha256:{:x}", Sha256::digest(key.to_string().as_bytes()));
        }
    }
    let tool_calls = turn
        .tool_calls
        .iter()
        .map(|call| json!({"name": call.name, "arguments": call.arguments}))
        .collect::<Vec<_>>();
    let evidence = json!({
        "error_code": error_code,
        // The native contract validates structured calls. Rewording an
        // explanation alone cannot fix a missing or malformed call.
        "tool_calls": tool_calls,
        "finish_reason": turn.finish_reason,
    });
    let bytes = serde_json::to_vec(&evidence).unwrap_or_default();
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn planner_last_observation(loop_state: &LoopState) -> String {
    let last_is_child_handoff = loop_state
        .last_output
        .as_deref()
        .and_then(|output| serde_json::from_str::<Value>(output).ok())
        .is_some_and(|value| {
            value.get("owner_layer").and_then(Value::as_str) == Some("subagent_runtime")
                && value.get("action").and_then(Value::as_str)
                    == Some("subagent_child_task_merge_reused")
        });
    if last_is_child_handoff {
        if let Some(handoff) = super::observed_output::latest_child_result_handoff(loop_state) {
            return handoff;
        }
    }
    if let Some(observation) = loop_state.task_observations.last().filter(|observation| {
        observation.get("owner_layer").and_then(Value::as_str) == Some("agent_loop")
            && observation.get("schema_version").and_then(Value::as_u64) == Some(1)
    }) {
        let serialized = observation.to_string();
        if loop_state.last_output.as_deref() == Some(serialized.as_str()) {
            return crate::truncate_for_log(&crate::visible_text::sanitize_user_visible_text(
                &serialized,
            ));
        }
    }
    super::observed_output::latest_structured_capability_observation(loop_state)
        .or_else(|| {
            loop_state
                .last_output
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(crate::truncate_for_log)
        })
        .or_else(|| loop_state.delivery_messages.last().cloned())
        .unwrap_or_default()
}

/// Planner-visible tool and skill inventory for one loop round.
///
/// This helper only prepares prompt/tool-library material. It must not build a
/// `PlanResult`, choose a capability, or short-circuit the planner LLM.
struct PlannerToolLibrary<'a> {
    state: &'a AppState,
    task: &'a ClaimedTask,
}

impl<'a> PlannerToolLibrary<'a> {
    fn new(state: &'a AppState, task: &'a ClaimedTask) -> Self {
        Self { state, task }
    }

    fn skill_context(
        &self,
        loop_state: &LoopState,
    ) -> super::planner_skill_context::PlannerSkillContext {
        build_planner_skill_context(self.state, self.task, loop_state)
    }

    fn tool_spec(&self, loop_state: &LoopState) -> Result<String, String> {
        if let Some(scope) = &loop_state.source_scope {
            return Ok(json!({"source_only":scope, "dispatch":"resolver_verifier"}).to_string());
        }
        let disclosed = self
            .disclosed_native_capability_groups(loop_state)
            .into_iter()
            .map(|group| group.skill_name)
            .collect::<BTreeSet<_>>();
        let mcp = self.mcp_capability_argument_schemas(loop_state);
        Ok(native_context_index::build_index(
            self.all_native_capability_groups(),
            &disclosed,
            mcp.into_keys().collect(),
        ))
    }

    fn callable_capability_names(&self, loop_state: &LoopState) -> Vec<String> {
        crate::capability_map::planner_callable_capability_names_for_task_with_mcp(
            self.state,
            self.task,
            &loop_state.loaded_mcp_capabilities,
        )
    }

    fn mcp_capability_argument_schemas(&self, loop_state: &LoopState) -> BTreeMap<String, Value> {
        crate::capability_map::planner_mcp_tools_for_task(
            self.state,
            self.task,
            &loop_state.loaded_mcp_capabilities,
        )
        .into_iter()
        .map(|tool| (tool.capability, tool.input_schema))
        .collect()
    }

    fn all_native_capability_groups(
        &self,
    ) -> Vec<crate::capability_map::PlannerNativeCapabilityGroup> {
        crate::capability_map::planner_native_capability_groups_for_task(self.state, self.task)
    }

    fn disclosed_native_capability_groups(
        &self,
        loop_state: &LoopState,
    ) -> Vec<crate::capability_map::PlannerNativeCapabilityGroup> {
        crate::capability_map::planner_disclosed_native_capability_groups_for_task(
            self.state,
            self.task,
            &loop_state.loaded_capability_skills,
        )
    }

    fn loadable_capability_group_names(&self, loop_state: &LoopState) -> Vec<String> {
        crate::capability_map::planner_loadable_capability_group_names_for_task(
            self.state,
            self.task,
            &loop_state.loaded_capability_skills,
        )
    }
}

fn verified_change_handoff(loop_state: &LoopState) -> Option<Value> {
    let last = loop_state.executed_step_results.last()?;
    let entry = loop_state.attempt_ledger_entries.last()?;
    if entry.execution_step_id.as_deref() != Some(last.step_id.as_str())
        || entry.status != "ok"
        || entry.exit_code != Some(0)
        || !last.is_ok()
        || loop_state.pending_user_input_required
        || loop_state
            .capability_results
            .last()
            .is_some_and(|result| result.continuation.is_some())
        || !super::loop_control::latest_step_verified_change(loop_state)
    {
        return None;
    }
    Some(json!({
        "schema_version": 1,
        "verification_status": "verified",
        "scope": "observed_checks_after_latest_edit",
        "next_step": "summarize",
        "last_observed_step": last.step_id,
    }))
}

pub(super) async fn plan_round_actions(
    state: &AppState,
    task: &ClaimedTask,
    goal: &str,
    user_text: &str,
    policy: &AgentLoopGuardPolicy,
    loop_state: &mut LoopState,
    turn_analysis_for_prompt: Option<&crate::turn_context::TurnAnalysis>,
    boundary_envelope_for_prompt: Option<&crate::turn_boundary_envelope::TurnBoundaryEnvelope>,
    _auto_locator_path: Option<&str>,
) -> Result<PlanResult, String> {
    let runtime_os = runtime_os_label();
    let runtime_shell = runtime_shell_label();
    let workspace_root = state.skill_rt.files_root().display().to_string();
    let agent_runtime_identity = state.agent_runtime_identity_label().to_string();
    let context_reads = execution_brief::start_reads(state, task, loop_state);
    let planner_tool_library = PlannerToolLibrary::new(state, task);
    let skill_context = planner_tool_library.skill_context(loop_state);
    let skill_playbooks = &skill_context.text;
    let tool_spec_template = planner_tool_library.tool_spec(loop_state)?;
    let turn_analysis =
        build_turn_analysis_prompt_block(turn_analysis_for_prompt, boundary_envelope_for_prompt);
    let request_language_hint =
        crate::language_policy::task_response_language_hint(state, task, user_text);
    let user_request_for_prompt =
        crate::language_policy::task_user_request_for_prompt(task, user_text);
    let attempt_ledger = build_attempt_ledger_compact(loop_state);
    info!(
        "{} loop_round_plan task_id={} round={} max_actions_per_turn={}",
        crate::highlight_tag("loop"),
        task.task_id,
        loop_state.round_no,
        policy.max_actions_per_turn
    );
    let task_policy = crate::task_execution_policy::effective_policy_for_task(state, task);
    let native_history = if loop_state.round_no > 1 && loop_state.source_scope.is_none() {
        build_loop_history_compact(loop_state)
    } else {
        String::new()
    };
    let native_last_output = planner_last_observation(loop_state);
    let native_attempt_ledger =
        native_ledger_projection::project(&attempt_ledger, &native_last_output);
    let previous_searches = super::capability_discovery::previous_searches(loop_state);
    let mut context_reads = execution_brief::collect_reads(context_reads).await;
    let recent_assistant_replies = std::mem::take(&mut context_reads.replies);
    let provider_timeout_seconds = loop_state
        .task_budget_slice
        .as_ref()
        .map(crate::task_budget_contract::TaskBudgetSlice::provider_call_timeout_seconds);
    if state.task_provider_quota_exhausted(&task.task_id).is_some() {
        return Err(llm_gateway::PROVIDER_QUOTA_TERMINATED.to_string());
    }
    if llm_gateway::has_native_tools(&state.task_llm_providers(task)) {
        let native_protocol = crate::bootstrap::load_required_prompt_template_for_state_with_meta(
            state,
            NATIVE_ACTION_PROTOCOL_PROMPT_LOGICAL_PATH,
        )
        .map_err(|error| error.to_string())?;
        let native_turn_context = crate::bootstrap::load_required_prompt_template_for_state_with_meta(
            state,
            NATIVE_TURN_CONTEXT_PROMPT_LOGICAL_PATH,
        )
        .map_err(|error| error.to_string())?;
        let contract = crate::repo::child_tasks::child_result_contract_for_task(task);
        let verified = verified_change_handoff(loop_state);
        let sections = context_sections::Sections::new(
            loop_state, boundary_envelope_for_prompt, contract.is_some(), verified.is_some(),
        );
        let active_protocol = sections.project(&native_protocol.template);
        let native_system_prompt = crate::render_prompt_template(
            &active_protocol,
            &[
                ("__TOOL_SPEC__", &tool_spec_template),
                ("__SKILL_PLAYBOOKS__", skill_playbooks),
                ("__CONFIG_RESPONSE_LANGUAGE__", &state.policy.command_intent.default_locale),
                ("__TASK_EXECUTION_POLICY__", &task_policy.to_machine_json().to_string()),
                ("__AGENT_RUNTIME_IDENTITY__", &agent_runtime_identity),
                ("__RUNTIME_OS__", &runtime_os),
                ("__RUNTIME_SHELL__", &runtime_shell),
                ("__WORKSPACE_ROOT__", &workspace_root),
            ],
        );
        let active_turn = sections.project(&native_turn_context.template);
        let projected_goal =
            context_sections::project_goal(&active_turn, &user_request_for_prompt, goal);
        let mut native_user_prompt = crate::render_prompt_template(
            &active_turn,
            &[
                ("__USER_REQUEST__", &user_request_for_prompt),
                ("__GOAL__", projected_goal),
                ("__TURN_ANALYSIS__", &turn_analysis),
                ("__REQUEST_LANGUAGE_HINT__", &request_language_hint),
                ("__ROUND__", &loop_state.round_no.to_string()),
                ("__HISTORY_COMPACT__", &native_history),
                ("__ATTEMPT_LEDGER__", &native_attempt_ledger),
                ("__LAST_ROUND_OUTPUT__", &native_last_output),
                ("__RECENT_ASSISTANT_REPLIES__", &recent_assistant_replies),
            ],
        );
        let workload = execution_brief::append(
            &mut native_user_prompt,
            loop_state,
            context_reads,
            turn_analysis_for_prompt.is_some_and(|t| t.attachment_processing_required)
                || boundary_envelope_for_prompt.is_some_and(|e| !e.attachment_refs.is_empty()),
        );
        context_sections::append_scope_repair(&mut native_user_prompt, loop_state);
        if let Some(index) = &previous_searches {
            native_user_prompt.push_str(&format!("\n\nprior_catalog_searches_v1={index}"));
        }
        // A material result must return control to the planner. Give it the
        // host's current validation verdict, including on the first resumed turn.
        if let Some(handoff) = verified {
            native_user_prompt.push_str(&format!("\n\nverified_change_handoff_v1={handoff}"));
        }
        if let Some(budget) =
            super::skill_execution::child_task_execution_policy::planner_budget_context(
                state, task, loop_state,
            )
        {
            native_user_prompt.push_str(&format!("\n\nchild_capability_budget_v1={budget}"));
        }
        if let Some(contract) = contract {
            native_user_prompt.push_str(&format!("\n\nchild_result_contract_v1={contract}"));
        }
        if let Some(constraints) =
            super::skill_execution::child_task_execution_policy::planner_argument_context(task)
        {
            native_user_prompt.push_str(&format!("\n\nchild_argument_constraints_v1={constraints}"));
        }
        if let Some(handoff) = super::observed_output::latest_child_result_handoff(loop_state) {
            if handoff != native_last_output {
                native_user_prompt.push_str(&format!("\n\nchild_result_handoff_v1={handoff}"));
            } else {
                native_user_prompt.push_str("\n\nchild_result_handoff_v1=see LAST_TOOL_OR_MODEL_OUTPUT");
                if let Some(count) =
                    child_result_review::reviewable_count(loop_state, &task.task_id, &handoff)
                {
                    native_user_prompt.push_str(&format!(
                        "\nread_only_child_review_v1={{\"reported_children\":{count},\"parent_review_required\":true}}"
                    ));
                }
            }
        }
        crate::log_prompt_render_with_version(
            state,
            &task.task_id,
            "native_action_protocol",
            &native_protocol.source,
            native_protocol.version.as_deref(),
            Some(loop_state.round_no),
        );
        crate::log_prompt_render_with_version(
            state,
            &task.task_id,
            "native_turn_context",
            &native_turn_context.source,
            native_turn_context.version.as_deref(),
            Some(loop_state.round_no),
        );
        crate::prompt_budget::publish_prompt_section_budget_report(
            state,
            task,
            "agent_loop_planner",
            &[
                crate::prompt_budget::PromptSection {
                    name: "native_protocol_template",
                    text: &active_protocol,
                    cacheability: "stable_prefix",
                    provenance: "prompt_registry",
                    omission_reason: None,
                },
                crate::prompt_budget::PromptSection {
                    name: "tool_spec",
                    text: &tool_spec_template,
                    cacheability: "registry_snapshot",
                    provenance: "capability_registry",
                    omission_reason: None,
                },
                crate::prompt_budget::PromptSection {
                    name: "skill_quick_index",
                    text: &skill_context.quick_index_text,
                    cacheability: "registry_snapshot",
                    provenance: "skill_registry",
                    omission_reason: None,
                },
                crate::prompt_budget::PromptSection {
                    name: "selected_skill_playbooks",
                    text: &skill_context.playbook_text,
                    cacheability: "task_scoped",
                    provenance: "generated_skill_prompts",
                    omission_reason: skill_context
                        .playbook_text
                        .is_empty()
                        .then_some("not_selected"),
                },
                crate::prompt_budget::PromptSection {
                    name: "turn_context",
                    text: &native_user_prompt,
                    cacheability: "dynamic_turn",
                    provenance: "agent_loop_state",
                    omission_reason: None,
                },
            ],
        );
        let mut native_prompt = format!("{native_system_prompt}\n\n{native_user_prompt}");
        let native_prompt_source = format!("{}+{}", native_protocol.source, native_turn_context.source);
        info!(
            "plan_llm_request task_id={} round={} planner_mode=native_tools prompt_chars={} tool_spec_chars={} skill_context_chars={} skill_context_mode={} selected_skills={} quick_index_chars={} playbook_chars={} recent_replies_chars={} user_request={}",
            task.task_id,
            loop_state.round_no,
            native_prompt.chars().count(),
            tool_spec_template.chars().count(),
            skill_playbooks.chars().count(),
            skill_context.disclosure_mode,
            skill_context.selected_skills.join(","),
            skill_context.quick_index_chars,
            skill_context.playbook_chars,
            recent_assistant_replies.chars().count(),
            crate::truncate_for_log(user_text)
        );
        let mut callable_capability_names = planner_tool_library.callable_capability_names(loop_state);
        let mut mcp_capability_argument_schemas =
            planner_tool_library.mcp_capability_argument_schemas(loop_state);
        let all_native_capability_groups = planner_tool_library.all_native_capability_groups();
        let mut native_capability_groups =
            planner_tool_library.disclosed_native_capability_groups(loop_state);
        child_native_argument_fields::restrict(
            state,
            task,
            &mut mcp_capability_argument_schemas,
            &mut native_capability_groups,
        );
        if let Some(lock) = &loop_state.source_scope {
            lock.filter_groups(state, task, &mut native_capability_groups);
            callable_capability_names.retain(|n| {
                native_capability_groups
                    .iter()
                    .any(|g| g.capability_names.contains(n))
            });
            mcp_capability_argument_schemas.clear();
        }
        let loadable_capability_group_names = if loop_state.source_scope.is_some() {
            Vec::new()
        } else {
            planner_tool_library.loadable_capability_group_names(loop_state)
        };
        let native_capability_group_map = native_capability_tool_map(&native_capability_groups);
        let native_callable_capability_names = disclosed_callable_capability_names(
            &callable_capability_names,
            &all_native_capability_groups,
            &native_capability_groups,
        );
        let selected_native_group_count = native_capability_groups
            .iter()
            .filter(|group| {
                loop_state
                    .loaded_capability_skills
                    .contains(&group.skill_name)
            })
            .count();
        let eager_native_group_count = native_capability_groups
            .len()
            .saturating_sub(selected_native_group_count);
        let mut native_request = native_planner_request(
            &native_system_prompt,
            &native_user_prompt,
            provider_timeout_seconds,
            &callable_capability_names,
            &mcp_capability_argument_schemas,
            &all_native_capability_groups,
            &native_capability_groups,
            &loadable_capability_group_names,
        );
        // The request owns its tool definitions and messages. Move the schema
        // maps into the validator and release the draft before waiting on I/O.
        let mut native_capability_argument_schemas = mcp_capability_argument_schemas;
        for group in native_capability_groups {
            native_capability_argument_schemas.extend(group.capability_argument_schemas);
        }
        drop((native_system_prompt, native_user_prompt, active_protocol, active_turn));
        workload.stamp(&mut native_request);
        if loop_state.conversation_input_revision > 0 {
            let insert_at = native_request
                .tools
                .iter()
                .position(|tool| tool.name == NATIVE_RESPOND_TOOL)
                .unwrap_or(native_request.tools.len());
            native_request.tools.insert(
                insert_at,
                active_turn_control_tool_definition(loop_state.conversation_input_revision),
            );
        }
        crate::prompt_budget::publish_model_tool_surface_budget_report(
            state,
            task,
            "agent_loop_planner",
            &native_request.tools,
            native_callable_capability_names.len(),
            eager_native_group_count,
            selected_native_group_count,
            skill_context.disclosure_mode,
        );
        let native_turn_result = llm_gateway::run_native_model_turn_with_fallback(
            state,
            task,
            &native_prompt,
            &native_prompt_source,
            &native_request,
        )
        .await;
        let native_turn_result = match native_turn_result {
            Err(error)
                if error == llm_gateway::CONTEXT_LENGTH_EXCEEDED_ERR
                    || error == llm_gateway::NATIVE_INPUT_TOO_LARGE_ERR =>
            {
                let mut recovery_observation = apply_context_length_recovery(
                    state,
                    task,
                    &mut native_request,
                    &mut native_prompt,
                    &error,
                )?;
                if error == llm_gateway::NATIVE_INPUT_TOO_LARGE_ERR {
                    recovery_observation["source"] = json!("host_context_estimate");
                    recovery_observation["reason_code"] =
                        json!(llm_gateway::NATIVE_INPUT_TOO_LARGE_ERR);
                }
                loop_state
                    .task_observations
                    .push(recovery_observation.clone());
                let _ = crate::task_event_transport::publish_claimed_event(
                    state,
                    task,
                    "context_length_recovery",
                    recovery_observation,
                );
                llm_gateway::run_native_model_turn_with_fallback(
                    state,
                    task,
                    &native_prompt,
                    &format!("{native_prompt_source}+context_length_recovery_v1"),
                    &native_request,
                )
                .await
            }
            result => result,
        }?;
        if let Some(native_turn) = native_turn_result {
            let mut native_turn = native_turn;
            if let Some(query_source) =
                normalize_empty_capability_loader_search(&mut native_turn, user_text)
            {
                loop_state.task_observations.push(json!({
                    "owner_layer": "planner",
                    "state": "recovered",
                    "reason_code": "native_capability_catalog_search_arguments_completed",
                    "source": query_source,
                }));
            }
            let mut repair_reason_codes = Vec::new();
            let mut repair_progress = NativeRepairProgress::from_loop_state(loop_state);
            loop {
                if normalize_native_clarify_relation(&mut native_turn) {
                    loop_state.task_observations.push(json!({
                        "owner_layer": "planner_contract",
                        "state": "normalized",
                        "reason_code": "native_clarify_relation_normalized",
                        "semantic_source": "model_terminal_intent",
                    }));
                }
                match actions_from_native_turn_with_schemas(
                    &native_turn,
                    &native_callable_capability_names,
                    &native_capability_group_map,
                    &native_capability_argument_schemas,
                    Some(loop_state),
                ) {
                    Ok(_) => break,
                    Err(error_code) => {
                        let repair_decision = repair_progress.observe(&error_code, &native_turn);
                        let (progress_digest, new_evidence) = match repair_decision {
                            NativeRepairDecision::Retry {
                                digest,
                                new_evidence,
                            } => (digest, new_evidence),
                            NativeRepairDecision::Stagnated { digest } => {
                                loop_state.task_observations.push(json!({
                                    "owner_layer": "planner",
                                    "state": "terminal",
                                    "reason_code": "native_plan_contract_repair_stagnated",
                                    "source_error_code": error_code,
                                    "repair_attempts": repair_progress.attempts,
                                    "progress_digest": digest,
                                    "stagnation_tolerance": repair_progress.stagnation_tolerance,
                                }));
                                return Err("native_plan_contract_repair_stagnated".to_string());
                            }
                            NativeRepairDecision::BudgetExhausted => {
                                loop_state.task_observations.push(json!({
                                    "owner_layer": "planner",
                                    "state": "checkpoint_required",
                                    "reason_code": "native_plan_contract_repair_budget_exhausted",
                                    "source_error_code": error_code,
                                    "repair_attempts": repair_progress.attempts,
                                    "budget_owner": "task_budget_manager",
                                }));
                                return Err("native_plan_contract_repair_budget_exhausted".to_string());
                            }
                        };
                        if new_evidence {
                            loop_state.task_observations.push(json!({
                                "owner_layer": "planner",
                                "state": "progress",
                                "reason_code": "native_plan_contract_repair_progress",
                                "source_error_code": error_code,
                                "repair_attempt": repair_progress.attempts,
                                "progress_digest": progress_digest,
                            }));
                        }
                        crate::assistant_presentation::abort_active_answer(
                            state,
                            task,
                            &error_code,
                            "assistant.output.contract_retry",
                            true,
                        );
                        warn!(
                            "native_plan_contract_retry task_id={} round={} attempt={} error_code={}",
                            task.task_id,
                            loop_state.round_no,
                            repair_reason_codes.len() + 1,
                            error_code
                        );
                        let repair_signal = native_contract_repair_signal_for_turn(
                            &error_code,
                            &native_turn,
                            &native_request,
                            &all_native_capability_groups,
                            &loadable_capability_group_names,
                            &native_capability_group_map,
                            &native_capability_argument_schemas,
                            Some(loop_state),
                            &native_callable_capability_names,
                        );
                        let repair_signal = execution_brief::annotate_repeated_repair(
                            repair_signal,
                            repair_progress.consecutive_stagnant,
                        );
                        let mut repair_request =
                            native_contract_retry_request(&native_request, &repair_signal);
                        let repair_signal = native_ledger_projection::compact_repair_schema(
                            &mut repair_request,
                            &repair_signal,
                        );
                        let repair_prompt = format!("{native_prompt}\n\n{repair_signal}");
                        let repair_source =
                            format!("{native_prompt_source}+inline:native_plan_contract_repair");
                        repair_reason_codes.push(error_code);
                        let repaired_turn = llm_gateway::run_native_model_turn_with_fallback(
                            state,
                            task,
                            &repair_prompt,
                            &repair_source,
                            &repair_request,
                        )
                        .await?;
                        let Some(mut repaired_turn) = repaired_turn else {
                            loop_state.task_observations.push(json!({
                                "owner_layer":"planner", "state":"terminal",
                                "reason_code":"native_plan_contract_repair_unavailable",
                                "source_error_code":repair_reason_codes.last(),
                            }));
                            return Err("native_plan_contract_repair_unavailable".into());
                        };
                        if let Some(groups) =
                            normalize_exact_capability_group_repair(&mut repaired_turn, &repair_signal)
                        {
                            loop_state.task_observations.push(json!({
                                "owner_layer": "planner",
                                "state": "recovered",
                                "reason_code": "native_capability_group_load_arguments_completed",
                                "source": "runtime_exact_repair_constraint",
                                "groups": groups,
                            }));
                        } else if let Some(query_source) =
                            normalize_empty_capability_loader_search(&mut repaired_turn, user_text)
                        {
                            loop_state.task_observations.push(json!({
                                "owner_layer": "planner",
                                "state": "recovered",
                                "reason_code": "native_capability_catalog_search_arguments_completed",
                                "source": query_source,
                            }));
                        }
                        native_turn = repaired_turn;
                    }
                }
            }
            let planner_notes = native_contract_repair_notes(&repair_reason_codes);
            let plan_actions = normalize_planned_actions(
                state,
                actions_from_native_turn_with_schemas(
                    &native_turn,
                    &callable_capability_names,
                    &native_capability_group_map,
                    &native_capability_argument_schemas,
                    Some(loop_state),
                )?,
            );
            let raw_plan_text =
                serde_json::to_string(&native_turn).map_err(|error| error.to_string())?;
            let mut plan_result = build_plan_result_with_notes(
                Some(state),
                goal,
                &raw_plan_text,
                PlanKind::Native,
                &plan_actions,
                &planner_notes,
            );
            record_conversation_input_planner_decision(state, task, loop_state, &plan_actions)?;
            preserve_native_respond_control_fields(&native_turn, &mut plan_result);
            log_plan_split(task, loop_state, &plan_result);
            return Ok(plan_result);
        }
    }
    let (prompt_name, prompt_source, prompt_version, mut prompt_text) = if loop_state.round_no <= 1 {
        let (prompt_name, prompt_logical_path) = round1_prompt_spec();
        let resolved = crate::bootstrap::load_required_prompt_template_for_state_with_meta(
            state,
            prompt_logical_path,
        )
        .map_err(|error| error.to_string())?;
        (
            prompt_name,
            resolved.source,
            resolved.version,
            build_single_plan_prompt(
                &resolved.template,
                &user_request_for_prompt,
                context_sections::project_goal(&resolved.template, &user_request_for_prompt, goal),
                &turn_analysis,
                &tool_spec_template,
                skill_playbooks,
                &recent_assistant_replies,
                &request_language_hint,
                &state.policy.command_intent.default_locale,
                &agent_runtime_identity,
                &runtime_os,
                &runtime_shell,
                &workspace_root,
            ),
        )
    } else {
        // Scoped native turns omit history. The text provider still needs
        // its original complete projection when switching protocols.
        let history_compact = if loop_state.source_scope.is_some() {
            build_loop_history_compact(loop_state)
        } else {
            native_history
        };
        let last_output = if native_last_output.is_empty() {
            "(none)".to_string()
        } else {
            native_last_output
        };
        let (prompt_name, prompt_logical_path) = incremental_prompt_spec();
        let resolved = crate::bootstrap::load_required_prompt_template_for_state_with_meta(
            state,
            prompt_logical_path,
        )
        .map_err(|error| error.to_string())?;
        (
            prompt_name,
            resolved.source,
            resolved.version,
            build_incremental_plan_prompt(
                &resolved.template,
                &user_request_for_prompt,
                context_sections::project_goal(&resolved.template, &user_request_for_prompt, goal),
                &turn_analysis,
                &tool_spec_template,
                skill_playbooks,
                &recent_assistant_replies,
                &request_language_hint,
                &state.policy.command_intent.default_locale,
                &agent_runtime_identity,
                loop_state.round_no,
                &history_compact,
                &native_attempt_ledger,
                &last_output,
                &runtime_os,
                &runtime_shell,
                &workspace_root,
            ),
        )
    };
    prompt_text.push_str(&format!("\n\ntask_execution_policy_v1={}", task_policy.to_machine_json()));
    if let Some(index) = &previous_searches {
        prompt_text.push_str(&format!("\nprior_catalog_searches_v1={index}"));
    }
    crate::prompt_budget::publish_text_planner_budget(
        state, task, &prompt_text, &tool_spec_template, skill_context.disclosure_mode,
    );
    crate::log_prompt_render_with_version(
        state,
        &task.task_id,
        prompt_name,
        &prompt_source,
        prompt_version.as_deref(),
        Some(loop_state.round_no),
    );
    info!(
        "plan_llm_request task_id={} round={} planner_mode=text_json_fallback prompt_chars={} tool_spec_chars={} skill_context_chars={} skill_context_mode={} selected_skills={} quick_index_chars={} playbook_chars={} recent_replies_chars={} user_request={}",
        task.task_id,
        loop_state.round_no,
        prompt_text.chars().count(),
        tool_spec_template.chars().count(),
        skill_playbooks.chars().count(),
        skill_context.disclosure_mode,
        skill_context.selected_skills.join(","),
        skill_context.quick_index_chars,
        skill_context.playbook_chars,
        recent_assistant_replies.chars().count(),
        crate::truncate_for_log(user_text)
    );
    let fallback_hints = crate::ChatRequestHints {
        timeout_seconds: provider_timeout_seconds,
        ..Default::default()
    };
    let plan_result = llm_gateway::run_with_fallback_with_hints(
        state,
        task,
        &prompt_text,
        &prompt_source,
        fallback_hints.clone(),
    )
    .await;
    let plan_raw = match plan_result {
        Err(error) if error == llm_gateway::CONTEXT_LENGTH_EXCEEDED_ERR => {
            let policy = crate::task_context_builder::ContextWindowPolicy::for_task(state, task)
                .ok_or_else(|| "context_window_capability_missing".to_string())?;
            let input_budget_tokens = policy
                .context_window_tokens
                .saturating_sub(policy.output_reserve_tokens)
                .saturating_sub(policy.tool_observation_reserve_tokens)
                .saturating_sub(policy.estimator_safety_margin_tokens);
            let prompt_tokens =
                crate::token_estimator::estimate_generic_tokens(&prompt_text).provider_tokens;
            let recovery_headroom = policy
                .output_reserve_tokens
                .saturating_add(policy.tool_observation_reserve_tokens)
                .saturating_add(policy.estimator_safety_margin_tokens)
                .max(1_024);
            let target_tokens = input_budget_tokens
                .min(prompt_tokens)
                .saturating_sub(recovery_headroom)
                .max(1_024);
            let recovery_prompt = compact_text_to_token_budget(&prompt_text, target_tokens);
            let observation = json!({
                "schema_version": 1,
                "observation_kind": "context_length_recovery_snapshot",
                "reason_code": "context_length_exceeded",
                "source": "provider_structured_error",
                "attempt": 1,
                "retry_limit": 1,
                "input_digest": format!("sha256:{:x}", Sha256::digest(prompt_text.as_bytes())),
                "output_digest": format!("sha256:{:x}", Sha256::digest(recovery_prompt.as_bytes())),
                "target_tokens": target_tokens,
                "completed_side_effect_replay": false,
                "canonical_task_events_preserved": true,
            });
            loop_state.task_observations.push(observation.clone());
            let _ = crate::task_event_transport::publish_claimed_event(
                state,
                task,
                "context_length_recovery",
                observation,
            );
            llm_gateway::run_with_fallback_with_hints(
                state,
                task,
                &recovery_prompt,
                &format!("{prompt_source}+context_length_recovery_v1"),
                fallback_hints,
            )
            .await?
        }
        result => result?,
    };
    info!(
        "plan_llm_response task_id={} round={} raw={}",
        task.task_id,
        loop_state.round_no,
        crate::truncate_for_log(&plan_raw)
    );
    let initial_actions = parse_single_plan_actions(&plan_raw, state, task)
        .await
        .map(|actions| normalize_planned_actions(state, actions));
    let (plan_actions, plan_kind, raw_plan_text, planner_notes) = if initial_actions.is_none() {
        let repair_reason = "plan_parse_failed";
        warn!(
            "plan_repair_required task_id={} round={} reason={}",
            task.task_id, loop_state.round_no, repair_reason
        );
        let repaired = repair_plan_actions(
            state,
            task,
            goal,
            &turn_analysis,
            user_text,
            repair_reason,
            &tool_spec_template,
            &skill_playbooks,
            &attempt_ledger,
            &plan_raw,
            loop_state.round_no,
            provider_timeout_seconds,
        )
        .await?;
        let repaired_actions = parse_single_plan_actions(&repaired, state, task)
            .await
            .map(|actions| normalize_planned_actions(state, actions));
        if let Some(actions) = repaired_actions {
            (
                actions,
                PlanKind::Repair,
                repaired,
                planner_notes_for_repair_success(repair_reason),
            )
        } else {
            return Err("plan_parse_failed_no_executable_steps".to_string());
        }
    } else {
        (
            initial_actions.expect("checked Some above"),
            if loop_state.round_no <= 1 {
                PlanKind::Single
            } else {
                PlanKind::Incremental
            },
            plan_raw.clone(),
            String::new(),
        )
    };
    let plan_result = build_plan_result_with_notes(
        Some(state),
        goal,
        &raw_plan_text,
        plan_kind,
        &plan_actions,
        &planner_notes,
    );
    record_conversation_input_planner_decision(state, task, loop_state, &plan_actions)?;
    log_plan_split(task, loop_state, &plan_result);
    Ok(plan_result)
}

fn record_conversation_input_planner_decision(
    state: &AppState,
    task: &ClaimedTask,
    loop_state: &LoopState,
    actions: &[AgentAction],
) -> Result<(), String> {
    let revision = loop_state.conversation_input_revision;
    if revision == 0 {
        return Ok(());
    }
    let decision_kind = if let Some(control_action) = actions.iter().find_map(|action| match action
    {
        AgentAction::CallTool { tool, args } if tool == NATIVE_CONTROL_ACTIVE_TURN_TOOL => args
            .get("action")
            .and_then(Value::as_str)
            .filter(|action| matches!(*action, "stop" | "pause")),
        _ => None,
    }) {
        control_action
    } else if actions
        .iter()
        .all(|action| matches!(action, AgentAction::Respond { .. }))
    {
        "respond"
    } else {
        "continue_or_amend"
    };
    let decision_ref = format!(
        "planner:{}:{}:{}:{}",
        task.task_id, loop_state.round_no, revision, decision_kind
    );
    crate::repo::conversation_inputs::record_conversation_input_decision(
        &state.core.db,
        &task.task_id,
        revision,
        decision_kind,
        &decision_ref,
    )
    .map(|_| {
        crate::conversation_input_event_transport::notify(state);
    })
    .map_err(|error| format!("conversation_input_decision_record_failed:{error}"))
}

fn disclosed_callable_capability_names(
    callable_capability_names: &[String],
    all_native_capability_groups: &[crate::capability_map::PlannerNativeCapabilityGroup],
    disclosed_native_capability_groups: &[crate::capability_map::PlannerNativeCapabilityGroup],
) -> Vec<String> {
    let registry_capabilities = all_native_capability_groups
        .iter()
        .flat_map(|group| group.capability_names.iter().cloned())
        .collect::<BTreeSet<_>>();
    let mut disclosed = callable_capability_names
        .iter()
        .filter(|name| !registry_capabilities.contains(*name))
        .cloned()
        .collect::<BTreeSet<_>>();
    disclosed.extend(
        disclosed_native_capability_groups
            .iter()
            .flat_map(|group| group.capability_names.iter().cloned()),
    );
    disclosed.into_iter().collect()
}

#[path = "planning/native_request.rs"]
mod native_request;
use native_request::native_planner_request;

fn active_turn_control_tool_definition(instruction_revision: u64) -> ModelToolDefinition {
    ModelToolDefinition {
        name: NATIVE_CONTROL_ACTIVE_TURN_TOOL.to_string(),
        description: "contract=active_turn_lifecycle_control;decision_owner=planner;actions=stop,pause;rollback=false".to_string(),
        input_schema: json!({
            "type": "object",
            "required": ["action", "expected_instruction_revision"],
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["stop", "pause"]
                },
                "expected_instruction_revision": {
                    "type": "integer",
                    "const": instruction_revision
                }
            },
            "additionalProperties": false
        }),
        strict: true,
    }
}

#[cfg(test)]
fn native_contract_repair_signal(error_code: &str) -> String {
    native_contract_repair_signal_with_context(error_code, None, None, &[], &[], &[])
}

fn native_contract_repair_signal_for_turn(
    error_code: &str,
    turn: &ModelTurnResponse,
    request: &ModelTurnRequest,
    all_native_capability_groups: &[crate::capability_map::PlannerNativeCapabilityGroup],
    loadable_capability_group_names: &[String],
    native_capability_groups: &BTreeMap<String, BTreeSet<String>>,
    capability_argument_schemas: &BTreeMap<String, Value>,
    loop_state: Option<&LoopState>,
    callable_capability_names: &[String],
) -> String {
    let failed_call = turn.tool_calls.iter().find(|call| {
        action_from_native_tool_call_with_schemas(
            call,
            native_capability_groups,
            capability_argument_schemas,
            loop_state,
        )
        .err()
        .as_deref()
            == Some(error_code)
            || (error_code == "native_plan_capability_not_in_runtime_catalog"
                && call
                    .arguments
                    .get("capability")
                    .and_then(Value::as_str)
                    .is_some_and(|capability| {
                        !callable_capability_names
                            .iter()
                            .any(|name| name == capability)
                    }))
    });
    let mut expected_schema = failed_call.and_then(|call| {
        request
            .tools
            .iter()
            .find(|tool| tool.name == call.name)
            .map(|tool| exact_schema_branch_for_call(&tool.input_schema, call))
    });
    let response_projection =
        failed_call
            .zip(expected_schema.as_ref())
            .and_then(|(call, schema)| {
                native_respond_repair::inactive_response_collection_repair(
                    error_code, call, schema, loop_state,
                )
            });
    let projection = response_projection.map(|(schema, projection)| {
        expected_schema = Some(schema);
        projection
    });
    let companion_context = required_companion_repair_context(
        error_code,
        request,
        all_native_capability_groups,
        loadable_capability_group_names,
        loop_state,
    );
    let required_companions = companion_context.capabilities;
    let available_tool_names = if error_code == "native_plan_unknown_tool" {
        request
            .tools
            .iter()
            .map(|tool| tool.name.clone())
            .collect::<Vec<_>>()
    } else {
        companion_context.available_tool_names
    };
    let suggested_capability_groups = if error_code == "native_plan_unknown_tool" {
        failed_call
            .map(|call| {
                all_native_capability_groups
                    .iter()
                    .filter(|group| {
                        loadable_capability_group_names.contains(&group.skill_name)
                            && group.capability_names.iter().any(|capability| {
                                native_group_leaf_tool_name(group, capability) == call.name
                                    || native_capability_leaf_tool_name(capability) == call.name
                            })
                    })
                    .map(|group| group.skill_name.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    } else if !required_companions.is_empty() {
        companion_context.suggested_group_names
    } else {
        Vec::new()
    };
    let signal = native_contract_repair_signal_with_context(
        error_code,
        failed_call,
        expected_schema,
        &available_tool_names,
        &suggested_capability_groups,
        &required_companions,
    );
    match projection {
        Some(projection) => {
            native_respond_repair::annotate_response_collection_repair(signal, projection)
        }
        None => signal,
    }
}

fn native_contract_repair_signal_with_context(
    error_code: &str,
    failed_call: Option<&ModelToolCall>,
    expected_schema: Option<Value>,
    available_tool_names: &[String],
    suggested_capability_groups: &[String],
    required_companions: &[String],
) -> String {
    let respond_contract_error = error_code.starts_with("native_respond_");
    let missing_native_function_call = error_code == "native_plan_respond_tool_required";
    let loader_contract_error = error_code.starts_with("native_capability_group_load_");
    let unknown_tool_error = error_code == "native_plan_unknown_tool";
    let companion_error = error_code == "native_plan_required_companion_capability_missing";
    let unknown_load_recovery = unknown_tool_error && !suggested_capability_groups.is_empty();
    let (default_tool_name, mut required_argument_fields, next_action) = if respond_contract_error {
        (
            NATIVE_RESPOND_TOOL,
            vec![
                "shape",
                "content",
                "items",
                "exact_item_count",
                "exact_visible_line_count",
                "fields",
                "observed_fields",
                "exact_field_count",
            ]
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>(),
            "retry_native_respond_call",
        )
    } else if missing_native_function_call {
        (
            NATIVE_CALL_CAPABILITY_TOOL,
            Vec::new(),
            "retry_with_required_native_function",
        )
    } else if companion_error {
        if suggested_capability_groups.is_empty() {
            (
                NATIVE_CALL_CAPABILITY_TOOL,
                Vec::new(),
                "call_required_companion_capabilities",
            )
        } else {
            (
                super::capability_discovery::RUNTIME_CAPABILITY_LOADER_TOOL,
                vec!["groups".to_string()],
                "load_required_companion_capability_groups",
            )
        }
    } else if loader_contract_error {
        (
            super::capability_discovery::RUNTIME_CAPABILITY_LOADER_TOOL,
            vec!["groups".to_string()],
            "retry_native_capability_group_load",
        )
    } else if unknown_tool_error {
        if unknown_load_recovery {
            (
                super::capability_discovery::RUNTIME_CAPABILITY_LOADER_TOOL,
                vec!["groups".to_string()],
                "load_explicitly_requested_capability_group",
            )
        } else {
            (
                NATIVE_CALL_CAPABILITY_TOOL,
                Vec::new(),
                "retry_with_available_native_tool",
            )
        }
    } else {
        (
            NATIVE_CALL_CAPABILITY_TOOL,
            vec!["capability".to_string(), "args".to_string()],
            "retry_native_tool_call",
        )
    };
    let exact_failed_tool = failed_call.is_some() && expected_schema.is_some();
    let failed_tool_name = failed_call.map(|call| call.name.as_str());
    let tool_name = if missing_native_function_call {
        None
    } else if unknown_tool_error {
        unknown_load_recovery.then_some(default_tool_name)
    } else if companion_error {
        (!suggested_capability_groups.is_empty()).then_some(default_tool_name)
    } else {
        Some(failed_tool_name.unwrap_or(default_tool_name))
    };
    let mut argument_constraints = Map::new();
    if respond_contract_error {
        if let Some(mismatch) =
            failed_call.and_then(|call| native_respond_repair::count_mismatch(error_code, call))
        {
            argument_constraints.insert("count_mismatch".into(), mismatch);
        }
        argument_constraints.insert(
            "response_shape_contract".to_string(),
            json!({
                "free_text": {
                    "content": "non_empty",
                    "items": "empty",
                    "exact_item_count": 0,
                    "exact_visible_line_count": "zero_or_requested_whole_answer_line_count",
                    "fields": "empty",
                    "observed_fields": "empty",
                    "exact_field_count": 0
                },
                "list": {
                    "content": "empty",
                    "items": "non_empty",
                    "exact_item_count": "must_equal_items_length",
                    "exact_visible_line_count": "zero_or_must_equal_items_length",
                    "fields": "empty",
                    "observed_fields": "empty",
                    "exact_field_count": 0
                },
                "object": {
                    "content": "empty",
                    "items": "empty",
                    "exact_item_count": 0,
                    "exact_visible_line_count": 0,
                    "fields": "non_empty",
                    "observed_fields": "empty",
                    "exact_field_count": "must_equal_fields_length"
                },
                "observed_object": {
                    "content": "empty",
                    "items": "empty",
                    "exact_item_count": 0,
                    "exact_visible_line_count": 0,
                    "fields": "empty",
                    "observed_fields": "non_empty",
                    "exact_field_count": "must_equal_observed_fields_length"
                }
            }),
        );
    }
    if missing_native_function_call {
        argument_constraints.insert(
            "required_native_function_outcome".to_string(),
            json!({
                "execution_remaining": "select_an_available_structured_capability_function",
                "execution_complete": "select_respond_with_the_complete_user_visible_answer",
                "bare_text": "rejected",
                "serialized_action_in_respond": "rejected"
            }),
        );
    }
    if matches!(
        error_code,
        "native_respond_object_field_json_invalid" | "native_respond_object_field_value_invalid"
    ) {
        argument_constraints.insert(
            "fields[].value_json".to_string(),
            json!({
                "type": "string",
                "encoding": "complete_serialized_json_value",
                "json_string_requires_surrounding_quotes": true,
                "json_null": "string_literal_null",
                "schema_level_null": "rejected",
                "malformed_json": "rejected"
            }),
        );
    }
    if matches!(
        error_code,
        "native_respond_observed_path_invalid" | "native_respond_observed_path_missing"
    ) {
        argument_constraints.insert(
            "observed_fields[].path".to_string(),
            json!({
                "selector": "machine_dotted_json_path",
                "success_roots": ["data", "data.extra", "data.output"],
                "failure_roots": ["status", "error.code", "error.message_key", "error.retryable", "error.details"],
                "array_index": "decimal_path_segment",
                "slash": "literal_object_key_character",
                "object_key_case": "preserved",
                "sibling_paths": ["data.output", "data.extra"],
                "examples": ["data.output.structured_content.status", "data.extra.items.0.name", "data.extra.fields./request", "error.details.structured_error.extra.error_code"],
                "bracket_notation": "rejected"
            }),
        );
    }
    if matches!(
        error_code,
        "native_respond_observed_step_id_invalid"
            | "native_respond_observed_step_id_ambiguous"
            | "native_respond_observed_capability_result_missing"
    ) {
        argument_constraints.insert("observed_fields[].step_id".to_string(), json!({
            "selector":"exact_current_loop_provenance_step_id", "omitted_or_null":"latest_eligible_capability_result",
            "unknown_or_ambiguous":"rejected", "cross_task_lookup":false,
        }));
    }
    if error_code == "native_plan_args_not_object" {
        argument_constraints.insert(
            "args".to_string(),
            json!({
                "type": "object",
                "encoding": "json_object",
                "empty_object": {},
                "string_value": "rejected"
            }),
        );
    }
    if unknown_load_recovery || (companion_error && !suggested_capability_groups.is_empty()) {
        argument_constraints.insert(
            "groups".to_string(),
            json!({
                "type": "array",
                "allowed_exact_tokens": suggested_capability_groups,
                "minItems": 1
            }),
        );
    }
    if exact_failed_tool && !loader_contract_error {
        if let Some(required) = expected_schema
            .as_ref()
            .and_then(|schema| schema.get("required"))
            .and_then(Value::as_array)
        {
            required_argument_fields = required
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
        }
    }
    if let Some(expected_schema) = expected_schema {
        argument_constraints.insert("exact_call_schema".to_string(), expected_schema);
    }
    json!({
        "protocol_observation": {
            "status": "error",
            "error_code": error_code,
            "tool_name": tool_name,
            "failed_tool_name": failed_tool_name,
            "exact_failed_tool": exact_failed_tool,
            "available_tool_names": available_tool_names,
            "suggested_capability_groups": suggested_capability_groups,
            "required_companion_capabilities": required_companions,
            "required_argument_fields": required_argument_fields,
            "argument_constraints": Value::Object(argument_constraints),
            "capability_value_source": "RUNTIME_CAPABILITY_MAP",
            "next_action": next_action
        }
    })
    .to_string()
}

fn native_contract_repair_notes(reason_codes: &[String]) -> String {
    if reason_codes.is_empty() {
        String::new()
    } else {
        format!(
            "native_contract_repair_reason_codes={}",
            reason_codes.join(",")
        )
    }
}

fn native_contract_retry_request(
    request: &ModelTurnRequest,
    repair_signal: &str,
) -> ModelTurnRequest {
    let mut request = request.clone();
    let repair_observation = serde_json::from_str::<Value>(repair_signal).ok();
    let error_code = repair_observation
        .as_ref()
        .and_then(|value| {
            value
                .pointer("/protocol_observation/error_code")
                .and_then(Value::as_str)
        })
        .unwrap_or_default();
    let repair_tool_name = repair_observation.as_ref().and_then(|value| {
        value
            .pointer("/protocol_observation/tool_name")
            .and_then(Value::as_str)
            .map(str::to_string)
    });
    let exact_failed_tool = repair_observation
        .as_ref()
        .and_then(|value| {
            value
                .pointer("/protocol_observation/exact_failed_tool")
                .and_then(Value::as_bool)
        })
        .unwrap_or(false);
    if error_code == "native_plan_unknown_tool"
        && repair_tool_name.as_deref()
            == Some(super::capability_discovery::RUNTIME_CAPABILITY_LOADER_TOOL)
    {
        request.tools.retain(|tool| {
            tool.name == super::capability_discovery::RUNTIME_CAPABILITY_LOADER_TOOL
        });
    } else if error_code == "native_plan_unknown_tool" {
        let available_tool_names = repair_observation
            .as_ref()
            .and_then(|value| {
                value
                    .pointer("/protocol_observation/available_tool_names")
                    .and_then(Value::as_array)
            })
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<BTreeSet<_>>();
        request
            .tools
            .retain(|tool| available_tool_names.contains(tool.name.as_str()));
    } else if error_code == "native_plan_required_companion_capability_missing"
        && repair_tool_name.is_none()
    {
        let available_tool_names = repair_observation
            .as_ref()
            .and_then(|value| {
                value
                    .pointer("/protocol_observation/available_tool_names")
                    .and_then(Value::as_array)
            })
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<BTreeSet<_>>();
        request
            .tools
            .retain(|tool| available_tool_names.contains(tool.name.as_str()));
    } else if let Some(repair_tool_name) = repair_tool_name {
        if exact_failed_tool {
            // Invalid arguments do not establish that the selected action was
            // appropriate. Keep the original catalog available for replanning.
            if repair_tool_name == NATIVE_RESPOND_TOOL
                || repair_tool_name == super::capability_discovery::RUNTIME_CAPABILITY_LOADER_TOOL
            {
                request.tools.retain(|tool| tool.name == repair_tool_name);
            }
        } else if repair_tool_name == NATIVE_CALL_CAPABILITY_TOOL {
            request
                .tools
                .retain(|tool| tool.name != NATIVE_RESPOND_TOOL);
        } else {
            request.tools.retain(|tool| tool.name == repair_tool_name);
        }
    }
    request.tool_choice = ModelToolChoice::Required;
    if repair_observation.as_ref().is_some_and(|observation| {
        observation
            .pointer("/protocol_observation/response_schema_projection/schema_version")
            .and_then(Value::as_u64)
            == Some(1)
            && observation
                .pointer("/protocol_observation/response_schema_projection/kind")
                .and_then(Value::as_str)
                == Some("inactive_empty_response_collections")
    }) {
        if let Some(schema) = repair_observation.as_ref().and_then(|observation| {
            observation.pointer("/protocol_observation/argument_constraints/exact_call_schema")
        }) {
            for tool in &mut request.tools {
                if tool.name == NATIVE_RESPOND_TOOL {
                    tool.input_schema = schema.clone();
                }
            }
        }
    }
    request
        .messages
        .push(ModelMessage::text(ModelRole::User, repair_signal));
    request
}

#[cfg(test)]
fn actions_from_native_turn(
    turn: &ModelTurnResponse,
    callable_capability_names: &[String],
) -> Result<Vec<AgentAction>, String> {
    actions_from_native_turn_with_groups(turn, callable_capability_names, &BTreeMap::new(), None)
}

#[cfg(test)]
fn actions_from_native_turn_with_groups(
    turn: &ModelTurnResponse,
    callable_capability_names: &[String],
    native_capability_groups: &BTreeMap<String, BTreeSet<String>>,
    loop_state: Option<&LoopState>,
) -> Result<Vec<AgentAction>, String> {
    actions_from_native_turn_with_schemas(
        turn,
        callable_capability_names,
        native_capability_groups,
        &BTreeMap::new(),
        loop_state,
    )
}

fn actions_from_native_turn_with_schemas(
    turn: &ModelTurnResponse,
    callable_capability_names: &[String],
    native_capability_groups: &BTreeMap<String, BTreeSet<String>>,
    capability_argument_schemas: &BTreeMap<String, Value>,
    loop_state: Option<&LoopState>,
) -> Result<Vec<AgentAction>, String> {
    if !turn.tool_calls.is_empty() {
        let actions = turn
            .tool_calls
            .iter()
            .map(|call| {
                action_from_native_tool_call_with_schemas(
                    call,
                    native_capability_groups,
                    capability_argument_schemas,
                    loop_state,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        if actions.iter().any(|action| {
            matches!(
                action,
                AgentAction::CallCapability { capability, .. }
                    if !callable_capability_names.iter().any(|name| name == capability)
            )
        }) {
            return Err("native_plan_capability_not_in_runtime_catalog".to_string());
        }
        if actions
            .iter()
            .any(|action| matches!(action, AgentAction::Respond { .. }))
            && actions.len() != 1
        {
            return Err("native_respond_mixed_actions".to_string());
        }
        if actions
            .iter()
            .any(|action| matches!(action, AgentAction::Respond { .. }))
            && loop_state
                .map(missing_required_companion_capabilities)
                .is_some_and(|missing| !missing.is_empty())
        {
            return Err("native_plan_required_companion_capability_missing".to_string());
        }
        return Ok(actions);
    }
    let content = turn.text.trim();
    if content.is_empty() {
        return Err("native_plan_empty".to_string());
    }
    Err("native_plan_respond_tool_required".to_string())
}

fn action_from_native_tool_call_with_schemas(
    call: &ModelToolCall,
    native_capability_groups: &BTreeMap<String, BTreeSet<String>>,
    capability_argument_schemas: &BTreeMap<String, Value>,
    loop_state: Option<&LoopState>,
) -> Result<AgentAction, String> {
    match call.name.as_str() {
        NATIVE_CALL_CAPABILITY_TOOL => {
            action_from_native_capability_call(call, capability_argument_schemas)
        }
        NATIVE_RESPOND_TOOL => action_from_native_respond_call(call, loop_state),
        NATIVE_CONTROL_ACTIVE_TURN_TOOL => {
            let arguments = call
                .arguments
                .as_object()
                .ok_or_else(|| "native_active_turn_control_arguments_not_object".to_string())?;
            if !matches!(
                arguments.get("action").and_then(Value::as_str),
                Some("stop" | "pause")
            ) {
                return Err("native_active_turn_control_action_invalid".to_string());
            }
            let expected_revision = arguments
                .get("expected_instruction_revision")
                .and_then(Value::as_u64)
                .ok_or_else(|| "native_active_turn_control_revision_missing".to_string())?;
            if loop_state.map(|state| state.conversation_input_revision) != Some(expected_revision)
            {
                return Err("native_active_turn_control_revision_conflict".to_string());
            }
            Ok(AgentAction::CallTool {
                tool: NATIVE_CONTROL_ACTIVE_TURN_TOOL.to_string(),
                args: call.arguments.clone(),
            })
        }
        super::capability_discovery::RUNTIME_CAPABILITY_LOADER_TOOL => {
            action_from_native_capability_group_load(call)
        }
        tool_name if native_capability_groups.contains_key(tool_name) => {
            let allowed = &native_capability_groups[tool_name];
            let Some(capability) = allowed.iter().next().filter(|_| allowed.len() == 1) else {
                return Err("native_plan_group_action_invalid".to_string());
            };
            if !call.arguments.is_object() {
                return Err("native_plan_args_not_object".to_string());
            }
            let arguments = capability_argument_schemas
                .get(capability)
                .map(|schema| normalize_native_argument_to_schema(schema, &call.arguments))
                .unwrap_or_else(|| call.arguments.clone());
            if capability_argument_schemas
                .get(capability)
                .is_some_and(|schema| schema_has_missing_required_fields(schema, &arguments))
            {
                return Err("native_plan_required_args_missing".to_string());
            }
            if capability_argument_schemas
                .get(capability)
                .is_some_and(|schema| {
                    !native_capability_tools::native_argument_values_valid(schema, &arguments)
                })
            {
                return Err("native_plan_args_schema_invalid".to_string());
            }
            Ok(AgentAction::CallCapability {
                capability: capability.clone(),
                args: arguments,
            })
        }
        _ => Err("native_plan_unknown_tool".to_string()),
    }
}

#[path = "planning/group_load.rs"]
mod group_load;
use group_load::action_from_native_capability_group_load;

fn action_from_native_capability_call(
    call: &ModelToolCall,
    capability_argument_schemas: &BTreeMap<String, Value>,
) -> Result<AgentAction, String> {
    let arguments = call
        .arguments
        .as_object()
        .ok_or_else(|| "native_plan_arguments_not_object".to_string())?;
    let capability = arguments
        .get("capability")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "native_plan_capability_missing".to_string())?;
    let args = match arguments.get("args") {
        Some(args) if args.is_object() => args.clone(),
        Some(Value::String(args))
            if args.is_empty()
                && capability_argument_schemas
                    .get(capability)
                    .is_some_and(schema_accepts_empty_object) =>
        {
            json!({})
        }
        _ => return Err("native_plan_args_not_object".to_string()),
    };
    let args = capability_argument_schemas
        .get(capability)
        .map(|schema| normalize_native_argument_to_schema(schema, &args))
        .unwrap_or(args);
    if let Some(schema) = capability_argument_schemas.get(capability) {
        if schema_has_missing_required_fields(schema, &args) {
            return Err("native_plan_required_args_missing".to_string());
        }
        if !native_capability_tools::native_argument_values_valid(schema, &args) {
            return Err("native_plan_args_schema_invalid".to_string());
        }
    }
    Ok(AgentAction::CallCapability {
        capability: capability.to_string(),
        args,
    })
}

#[path = "planning/typed_arguments.rs"]
mod typed_arguments;
use typed_arguments::{normalize_native_argument_to_schema, normalized_native_array_argument};

fn schema_accepts_empty_object(schema: &Value) -> bool {
    schema.get("type").and_then(Value::as_str) == Some("object")
        && schema
            .get("required")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
        && schema.get("additionalProperties").and_then(Value::as_bool) == Some(false)
}

fn schema_has_missing_required_fields(schema: &Value, arguments: &Value) -> bool {
    let Some(arguments) = arguments.as_object() else {
        return true;
    };
    let properties = schema.get("properties").and_then(Value::as_object);
    schema
        .get("required")
        .and_then(Value::as_array)
        .is_some_and(|required| {
            required.iter().filter_map(Value::as_str).any(|field| {
                arguments.get(field).is_none_or(|value| {
                    !crate::schema_contract::required_value_is_present(
                        properties.and_then(|properties| properties.get(field)),
                        value,
                    )
                })
            })
        })
}

fn log_plan_split(task: &ClaimedTask, loop_state: &LoopState, plan_result: &PlanResult) {
    let labels = plan_result.step_labels();
    info!(
        "act_split_trace task_id={} round={} split_steps={}",
        task.task_id,
        loop_state.round_no,
        serde_json::to_string(&labels).unwrap_or_else(|_| "[]".to_string())
    );
}

fn planner_notes_for_repair_success(repair_reason: &str) -> String {
    format!("repair_reason_code={repair_reason}")
}

#[cfg(test)]
#[path = "planning_native_artifact_tests.rs"]
mod native_artifact_tests;
#[cfg(test)]
#[path = "planning_native_tests.rs"]
mod native_tests;

#[cfg(test)]
#[path = "planning/repair_catalog_tests.rs"]
mod repair_catalog_tests;

#[cfg(test)]
#[path = "planning/required_literal_args_tests.rs"]
mod required_literal_args_tests;

#[path = "planning/child_result_review.rs"]
mod child_result_review;

#[cfg(test)]
#[path = "planning/child_result_handoff_tests.rs"]
mod child_result_handoff_tests;

#[cfg(test)]
#[path = "planning/verified_change_tests.rs"]
mod verified_change_tests;
