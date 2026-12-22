use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use std::time::{SystemTime, UNIX_EPOCH};

use super::{
    agent_context_allows_observed_output_language_fallback,
    append_compound_file_delivery_token_from_route, attach_execution_summary_to_delivery,
    backfill_delivery_from_last_outputs, build_execution_summary_message,
    build_execution_summary_messages, build_pending_user_input_clarify_reason,
    content_evidence_missing_target_answer, content_evidence_step_failure_answer,
    content_evidence_terminal_respond_is_contractual_answer,
    delivery_contract_suppresses_execution_summary, deterministic_matrix_observed_shape_answer,
    deterministic_missing_observed_target_answer, direct_exact_scalar_path_from_dry_run_payload,
    direct_file_token_from_observed_auto_locator_filename,
    direct_file_token_from_observed_find_entries, direct_file_token_from_observed_inventory,
    direct_non_builtin_skill_raw_answer, direct_publishable_observed_answer,
    direct_scalar_observed_answer, direct_structured_observed_answer,
    discard_non_answer_separator_delivery_for_broad_structured_read,
    discard_observed_passthrough_delivery_when_structured_answer_available,
    effective_agent_run_context_for_finalization, final_answer_text_from_delivery,
    finalize_loop_reply, finalizer_requires_clarify,
    generated_delivery_existing_file_content_synthesis_token, has_missing_file_search_evidence,
    latest_file_delivery_observation_is_missing, looks_like_structured_machine_output,
    missing_file_path_from_output, normalize_file_token_delivery_from_auto_locator,
    normalize_file_token_delivery_from_observed_paths,
    observed_delivery_has_complete_contract_evidence,
    observed_execution_without_publishable_delivery_outcome,
    observed_execution_without_publishable_delivery_reply, observed_synthesis_unavailable_reply,
    output_text_from_execution_result, pre_execution_confirmation_checkpoint_seed,
    prefer_observed_answer_for_exact_contract, preferred_route_clarify_question,
    preserve_compound_content_summary_with_file_token, priority_last_respond_for_final_delivery,
    replace_delivery_with_latest_tail_read_range_answer,
    resolve_file_token_from_auto_locator_answer, route_allows_file_token_only_fallback,
    route_structured_clarify_context, run_deterministic_fallback_renderer_registry,
    run_task_lifecycle_renderer_registry, should_drop_passthrough_delivery_for_content_evidence,
    should_return_missing_file_delivery_reply, structured_json_values_from_output,
    successful_delivery_final_status, verify_summary_requires_resume_confirmation,
    visible_answer_is_machine_payload, visible_answer_is_observed_machine_projection,
    visible_machine_payload_should_remain_structured,
};
use crate::executor::{StepExecutionResult, StepExecutionStatus};
use crate::{
    AgentRuntimeConfig, AppState, ClaimedTask, IntentOutputContract, OutputLocatorKind,
    OutputResponseShape, SkillViewsSnapshot, ToolsPolicy, DEFAULT_AGENT_ID,
};
use claw_core::config::{AgentConfig, ToolsConfig};
use claw_core::skill_registry::SkillsRegistry;

#[test]
fn visible_answer_machine_payload_detection_is_structural() {
    assert!(visible_answer_is_machine_payload(
        r#"{"status":"ok","candidates":["tools.allow_sudo=true"]}"#
    ));
    assert!(visible_answer_is_machine_payload(
        r#"{"schema_version":1,"status":"ok","steps":[{"action":"ingest","path":"README.md"}]}"#
    ));
    assert!(!visible_answer_is_machine_payload(
        "configs/config.toml has one observed risk."
    ));
}

#[test]
fn visible_answer_machine_projection_detection_uses_observed_json() {
    let mut loop_state = crate::agent_engine::LoopState::new();
    loop_state.executed_step_results.push(ok_step_result(
        "step_1",
        "config_basic",
        r#"{"extra":{"field_path":"llm.selected_vendor","value":"minimax"}}"#,
    ));

    assert!(visible_answer_is_observed_machine_projection(
        &loop_state,
        "llm.selected_vendor"
    ));
    assert!(!visible_answer_is_observed_machine_projection(
        &loop_state,
        "minimax"
    ));
    assert!(!visible_answer_is_observed_machine_projection(
        &loop_state,
        "configs/config.toml"
    ));
}

#[test]
fn visible_answer_machine_projection_preserves_only_declared_delivery_filenames() {
    let mut state = crate::agent_engine::LoopState::new();
    state.executed_step_results.push(ok_step_result(
        "step_1", "lookup", r#"{"data":{"filename":"report_01.txt"}}"#,
    ));
    assert!(visible_answer_is_observed_machine_projection(&state, "report_01.txt"));
    state.executed_step_results.push(ok_step_result(
        "step_2", "export", r#"{"status":"ok","extra":{"delivery":{"deliver_to_user":true},"artifacts":[{"filename":"report_01.txt","path":"files/report_01.txt"},{"filename":"other.name","path":"files/unrelated"}],"message_key":"delivery.internal"}}"#,
    ));
    assert!(!visible_answer_is_observed_machine_projection(&state, "report_01.txt"));
    assert!(visible_answer_is_observed_machine_projection(&state, "other.name"));
    assert!(visible_answer_is_observed_machine_projection(&state, "delivery.internal"));
    state.executed_step_results[1].status = crate::executor::StepExecutionStatus::Error;
    assert!(visible_answer_is_observed_machine_projection(&state, "report_01.txt"));
}

#[test]
fn priority_last_respond_does_not_override_qualified_delivery_after_tool_observation() {
    let mut loop_state = crate::agent_engine::LoopState::new();
    loop_state
        .delivery_messages
        .push("完整观察答案，包含日志分析、文档摘要和表格".to_string());
    loop_state.last_user_visible_respond = Some("| name | score |".to_string());
    loop_state.executed_step_results.push(StepExecutionResult {
        step_id: "step_3".to_string(),
        skill: "transform".to_string(),
        status: StepExecutionStatus::Ok,
        output: Some("| name | score |".to_string()),
        error: None,
        started_at: 0,
        finished_at: 0,
    });
    let summary = crate::task_journal::TaskJournalFinalizerSummary {
        disposition: Some(crate::finalize::FinalizerDisposition::QualifiedCompletion),
        ..Default::default()
    };

    assert!(priority_last_respond_for_final_delivery(&loop_state, Some(&summary), false).is_none());
}

#[test]
fn priority_last_respond_does_not_override_delivery_when_summary_is_missing() {
    let mut loop_state = crate::agent_engine::LoopState::new();
    loop_state
        .delivery_messages
        .push("完整观察答案，包含日志分析、文档摘要和表格".to_string());
    loop_state.last_user_visible_respond = Some("| name | score |".to_string());
    loop_state.executed_step_results.push(StepExecutionResult {
        step_id: "step_3".to_string(),
        skill: "transform".to_string(),
        status: StepExecutionStatus::Ok,
        output: Some("| name | score |".to_string()),
        error: None,
        started_at: 0,
        finished_at: 0,
    });

    assert!(priority_last_respond_for_final_delivery(&loop_state, None, false).is_none());
}

#[test]
fn priority_last_respond_keeps_explicit_respond_step_priority() {
    let mut loop_state = crate::agent_engine::LoopState::new();
    loop_state
        .delivery_messages
        .push("older delivery".to_string());
    loop_state.last_user_visible_respond = Some("explicit respond answer".to_string());
    loop_state.executed_step_results.push(StepExecutionResult {
        step_id: "step_4".to_string(),
        skill: "respond".to_string(),
        status: StepExecutionStatus::Ok,
        output: Some("explicit respond answer".to_string()),
        error: None,
        started_at: 0,
        finished_at: 0,
    });
    let summary = crate::task_journal::TaskJournalFinalizerSummary {
        disposition: Some(crate::finalize::FinalizerDisposition::QualifiedCompletion),
        ..Default::default()
    };

    assert_eq!(
        priority_last_respond_for_final_delivery(&loop_state, Some(&summary), false)
            .map(String::as_str),
        Some("explicit respond answer")
    );
}

#[test]
fn subagent_runtime_machine_payload_remains_structured_for_final_delivery() {
    assert!(visible_machine_payload_should_remain_structured(
        r#"{"output_format":"machine_json","owner_layer":"subagent_runtime","execution_mode":"bounded_parallel_readonly_child_runs","aggregation":{"finding_refs":[]}}"#,
        None
    ));
}

#[test]
fn child_machine_fields_keep_their_declared_shape_without_changing_ordinary_json_delivery() {
    let mut child = claimed_task("child-machine-delivery");
    child.payload_json = serde_json::json!({"task_role":"subagent_child","child_task_contract":{
        "result_contract":{"output_format":"machine_json","required_keys":["risks","candidates"]}
    }})
    .to_string();
    let result = r#"{"risks":[],"candidates":["observed_entry"]}"#;
    assert!(visible_answer_is_machine_payload(result));
    assert!(visible_machine_payload_should_remain_structured(
        result,
        Some(&child)
    ));
    assert!(!visible_machine_payload_should_remain_structured(
        r#"{"risks":[]}"#,
        Some(&child)
    ));
    assert!(!visible_machine_payload_should_remain_structured(
        result,
        Some(&claimed_task("main"))
    ));
    assert!(!visible_machine_payload_should_remain_structured(
        result, None
    ));
}

#[path = "loop_reply_execution_summary_tests.rs"]
mod execution_summary_tests;

#[path = "loop_reply_exact_contract_tests.rs"]
mod exact_contract_tests;

#[path = "loop_reply_content_evidence_tests.rs"]
mod content_evidence_tests;

#[path = "loop_reply_missing_delivery_tests.rs"]
mod missing_delivery_tests;

#[path = "loop_reply_structured_observation_tests.rs"]
mod structured_observation_tests;

#[path = "loop_reply_execution_status_tests.rs"]
mod execution_status_tests;

#[path = "loop_reply_observed_contract_tests.rs"]
mod observed_contract_tests;

#[path = "loop_reply_error_finalize_tests.rs"]
mod error_finalize_tests;

#[path = "loop_reply_scalar_direct_tests.rs"]
mod scalar_direct_tests;

#[path = "loop_reply_file_delivery_tests.rs"]
mod file_delivery_tests;

#[path = "loop_reply_file_missing_tests.rs"]
mod file_missing_tests;

#[path = "loop_reply_delivery_backfill_tests.rs"]
mod delivery_backfill_tests;

#[path = "loop_reply_content_evidence_passthrough_tests.rs"]
mod content_evidence_passthrough_tests;

#[path = "loop_reply_machine_envelope_tests.rs"]
mod machine_envelope_tests;

#[path = "loop_reply_clarify_envelope_tests.rs"]
mod clarify_envelope_tests;

#[path = "loop_reply_task_lifecycle_renderers_tests.rs"]
mod task_lifecycle_renderers_tests;

#[path = "loop_reply_deterministic_fallback_renderers_tests.rs"]
mod deterministic_fallback_renderers_tests;

#[path = "loop_reply_artifact_renderers_tests.rs"]
mod artifact_renderers_tests;

#[path = "loop_reply_route_helpers_tests.rs"]
mod route_helpers_tests;

#[path = "loop_reply_tail_read_tests.rs"]
mod tail_read_tests;

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let mut path = std::env::temp_dir();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time before unix epoch")
            .as_nanos();
        path.push(format!(
            "clawd_loop_finalize_{prefix}_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

fn claimed_task(task_id: &str) -> ClaimedTask {
    ClaimedTask {
        claim_attempt: 0,
        task_id: task_id.to_string(),
        user_id: 1,
        chat_id: 1,
        user_key: None,
        channel: "test".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: "{}".to_string(),
    }
}

fn test_state() -> AppState {
    let agents_by_id = HashMap::from([(
        DEFAULT_AGENT_ID.to_string(),
        AgentRuntimeConfig::from_config(&AgentConfig::default(), Vec::new()),
    )]);
    AppState {
        core: crate::CoreServices {
            agents_by_id: Arc::new(std::sync::RwLock::new(Arc::new(agents_by_id))),
            agent_runtime_leases: Arc::new(std::sync::RwLock::new(HashMap::new())),
            skill_views_snapshot: Arc::new(RwLock::new(Arc::new(SkillViewsSnapshot {
                binding: Default::default(),
                registry: None,
                skills_list: Arc::new(
                    ["crypto".to_string(), "stock".to_string()]
                        .into_iter()
                        .collect::<HashSet<_>>(),
                ),
            }))),
            ..crate::CoreServices::test_default()
        },
        skill_rt: crate::SkillRuntime {
            tools_policy: Arc::new(
                ToolsPolicy::from_config(&ToolsConfig::default()).expect("tools policy"),
            ),
            ..crate::SkillRuntime::test_default()
        },
        policy: crate::PolicyConfig::test_default(),
        worker: crate::WorkerConfig::test_default(),
        metrics: crate::TaskMetricsRegistry::default(),
        channels: crate::ChannelConfig::default(),
        reload_ctx: crate::ReloadContext::default(),
        ask_states: crate::AskStateRegistry::default(),
    }
}

fn test_state_with_registry(toml: &str, skills: &[&str]) -> AppState {
    let path = std::env::temp_dir().join(format!(
        "loop_reply_registry_{}_{}.toml",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    std::fs::write(&path, toml).expect("write registry");
    let registry = Arc::new(SkillsRegistry::load_from_path(&path).expect("load registry"));
    let _ = std::fs::remove_file(path);
    let mut state = test_state();
    state.core.skill_views_snapshot = Arc::new(RwLock::new(Arc::new(SkillViewsSnapshot {
        binding: Default::default(),
        registry: Some(registry),
        skills_list: Arc::new(skills.iter().map(|skill| (*skill).to_string()).collect()),
    })));
    state
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn verify_summary(
    mode: crate::verifier::VerifyMode,
) -> crate::task_journal::TaskJournalVerifySummary {
    crate::task_journal::TaskJournalVerifySummary {
        mode,
        approved: true,
        needs_confirmation: true,
        ..Default::default()
    }
}

fn finalizer_summary(
    disposition: crate::finalize::FinalizerDisposition,
) -> crate::task_journal::TaskJournalFinalizerSummary {
    crate::task_journal::TaskJournalFinalizerSummary {
        disposition: Some(disposition),
        ..Default::default()
    }
}

fn message_has_machine_key(text: &str, expected: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text.trim())
        .ok()
        .and_then(|payload| {
            payload
                .pointer("/message_key")
                .and_then(serde_json::Value::as_str)
                .map(|value| value == expected)
        })
        .unwrap_or_else(|| text.contains(&format!("message_key={expected}")))
}

fn message_has_reason_code(text: &str, expected: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text.trim())
        .ok()
        .and_then(|payload| {
            payload
                .pointer("/reason_code")
                .and_then(serde_json::Value::as_str)
                .map(|value| value == expected)
        })
        .unwrap_or_else(|| text.contains(&format!("reason_code={expected}")))
}

fn assert_missing_file_delivery_text(text: &str) {
    let trimmed = text.trim();
    assert!(!trimmed.is_empty());
    assert!(
        serde_json::from_str::<serde_json::Value>(trimmed).is_err(),
        "missing-file reply must not expose raw machine JSON: {text}"
    );
    assert!(
        !message_has_machine_key(text, "clawd.msg.delivery.file_not_found_path_next_step")
            && !message_has_machine_key(text, "clawd.msg.delivery.file_not_found_next_step"),
        "missing-file reply must not expose a message_key as user text: {text}"
    );
    assert!(
        !message_has_reason_code(text, "missing_file_delivery_not_found"),
        "missing-file reply must not expose a reason_code as user text: {text}"
    );
}

fn scalar_route_result() -> IntentOutputContract {
    IntentOutputContract {
        exact_sentence_count: None,
        response_shape: OutputResponseShape::Scalar,
        requires_content_evidence: true,
        delivery_required: false,
        locator_kind: OutputLocatorKind::Filename,
        delivery_intent: Default::default(),
        locator_hint: "package.json".to_string(),
        selection: crate::OutputSelectionContract::default(),
    }
}

fn free_route_result() -> IntentOutputContract {
    let mut route = scalar_route_result();
    route.response_shape = OutputResponseShape::Free;
    route.requires_content_evidence = false;
    route
}

#[test]
fn finalization_prefers_latest_planner_contract_over_initial_context() {
    let context = crate::agent_engine::AgentRunContext {
        output_contract: Some(free_route_result()),
        ..Default::default()
    };
    let mut loop_state = crate::agent_engine::LoopState::new();
    loop_state.output_contract = Some(scalar_route_result());

    let effective = effective_agent_run_context_for_finalization(Some(&context), &loop_state)
        .expect("effective finalization context");
    assert_eq!(
        effective
            .output_contract
            .as_ref()
            .map(|contract| contract.response_shape),
        Some(OutputResponseShape::Scalar)
    );
}

fn plan_result_with_steps(steps: Vec<crate::PlanStep>) -> crate::PlanResult {
    crate::PlanResult {
        goal: "test goal".to_string(),
        missing_slots: Vec::new(),
        needs_confirmation: false,
        output_contract: None,
        steps,
        planner_notes: String::new(),
        plan_kind: crate::PlanKind::Single,
        raw_plan_text: String::new(),
    }
}

fn plan_result_with_raw_text(raw_plan_text: &str) -> crate::PlanResult {
    crate::PlanResult {
        raw_plan_text: raw_plan_text.to_string(),
        ..plan_result_with_steps(Vec::new())
    }
}

#[tokio::test]
async fn finalize_loop_reply_attaches_requested_control_machine_envelope() {
    let state = test_state();
    let task = claimed_task("task-control-envelope");
    let route = scalar_route_result();
    let planner_output_contract = route.clone();
    let agent_run_context = crate::agent_engine::AgentRunContext {
        output_contract: Some(route.clone()),
        turn_analysis: Some(crate::turn_context::TurnAnalysis {
            turn_type: Some(crate::turn_context::TurnType::TaskRequest),
            target_task_policy: Some(crate::turn_context::TargetTaskPolicy::Standalone),
            should_interrupt_active_run: false,
            state_patch: Some(serde_json::json!({
                "required_machine_fields": [
                    "decision_envelope.control_intent",
                    "decision_envelope.capability_ref"
                ]
            })),
            attachment_processing_required: false,
        }),
        ..Default::default()
    };
    let mut loop_state = crate::agent_engine::LoopState::new();
    loop_state.output_contract = Some(planner_output_contract);
    loop_state
        .delivery_messages
        .push("# Agent Runtime".to_string());
    loop_state.output_vars.insert(
        "agent_loop.decision_envelope".to_string(),
        serde_json::json!({
            "control_intent": "act",
            "terminal_intent": "continue",
            "decision": "call_capability",
            "capability_ref": "fs_basic",
            "control_reason_code": "agent_loop_control_act_first_action"
        })
        .to_string(),
    );

    let reply = finalize_loop_reply(
        &state,
        &task,
        "return heading and decision envelope control fields",
        loop_state,
        Some(&agent_run_context),
    )
    .await
    .expect("finalize should attach requested control envelope");

    let envelope = reply
        .messages
        .iter()
        .find_map(|message| {
            let payload = serde_json::from_str::<serde_json::Value>(message.trim()).ok()?;
            (payload
                .get("owner_layer")
                .and_then(serde_json::Value::as_str)
                == Some("agent_loop_control"))
            .then_some(payload)
        })
        .expect("agent_loop_control envelope");
    assert_eq!(
        envelope
            .pointer("/decision_envelope/control_intent")
            .and_then(serde_json::Value::as_str),
        Some("act")
    );
    assert_eq!(
        envelope
            .pointer("/decision_envelope/capability_ref")
            .and_then(serde_json::Value::as_str),
        Some("fs_basic")
    );
    assert!(envelope
        .pointer("/output_contract/contract_marker")
        .is_none());
    assert!(envelope
        .pointer("/output_contract/final_answer_shape")
        .and_then(serde_json::Value::as_str)
        .is_some());
    assert!(reply.text.contains("control_intent"));
    assert!(reply.text.contains("# Agent Runtime"));
}

#[tokio::test]
async fn finalize_loop_reply_does_not_attach_control_envelope_without_structured_request() {
    let state = test_state();
    let task = claimed_task("task-no-control-envelope");
    let agent_run_context = crate::agent_engine::AgentRunContext {
        output_contract: Some(scalar_route_result()),
        ..Default::default()
    };
    let mut loop_state = crate::agent_engine::LoopState::new();
    loop_state
        .delivery_messages
        .push("# Agent Runtime".to_string());
    loop_state.output_vars.insert(
        "agent_loop.first_act_decision_envelope".to_string(),
        serde_json::json!({
            "control_intent": "act",
            "terminal_intent": "continue",
            "decision": "call_capability",
            "capability_ref": "fs_basic"
        })
        .to_string(),
    );
    loop_state.output_vars.insert(
        "agent_loop.decision_envelope".to_string(),
        serde_json::json!({
            "control_intent": "answer",
            "terminal_intent": "answer",
            "decision": "synthesize_answer",
            "capability_ref": "synthesize_answer"
        })
        .to_string(),
    );

    let reply = finalize_loop_reply(
        &state,
        &task,
        "return heading",
        loop_state,
        Some(&agent_run_context),
    )
    .await
    .expect("finalize should not attach control envelope");

    assert!(!reply.messages.iter().any(|message| {
        serde_json::from_str::<serde_json::Value>(message.trim())
            .ok()
            .and_then(|payload| {
                payload
                    .get("owner_layer")
                    .and_then(serde_json::Value::as_str)
                    .map(|owner| owner == "agent_loop_control")
            })
            .unwrap_or(false)
    }));
}

#[tokio::test]
async fn finalize_loop_reply_does_not_attach_control_envelope_from_route_machine_token() {
    let state = test_state();
    let task = claimed_task("task-control-envelope-route-token");
    let route = scalar_route_result();
    let agent_run_context = crate::agent_engine::AgentRunContext {
        output_contract: Some(route.clone()),
        ..Default::default()
    };
    let mut loop_state = crate::agent_engine::LoopState::new();
    loop_state
        .delivery_messages
        .push("# Agent Runtime".to_string());
    loop_state.output_vars.insert(
        "agent_loop.first_act_decision_envelope".to_string(),
        serde_json::json!({
            "control_intent": "act",
            "terminal_intent": "continue",
            "decision": "call_capability",
            "capability_ref": "fs_basic"
        })
        .to_string(),
    );
    loop_state.output_vars.insert(
        "agent_loop.decision_envelope".to_string(),
        serde_json::json!({
            "control_intent": "answer",
            "terminal_intent": "answer",
            "decision": "synthesize_answer",
            "capability_ref": "synthesize_answer"
        })
        .to_string(),
    );

    let reply = finalize_loop_reply(
        &state,
        &task,
        "return heading",
        loop_state,
        Some(&agent_run_context),
    )
    .await
    .expect("finalize should not attach control envelope from route machine token");

    assert!(!reply.messages.iter().any(|message| {
        serde_json::from_str::<serde_json::Value>(message.trim())
            .ok()
            .and_then(|payload| {
                payload
                    .get("owner_layer")
                    .and_then(serde_json::Value::as_str)
                    .map(|owner| owner == "agent_loop_control")
            })
            .unwrap_or(false)
    }));
}

fn ok_step_result(step_id: &str, skill: &str, output: &str) -> StepExecutionResult {
    StepExecutionResult {
        step_id: step_id.to_string(),
        skill: skill.to_string(),
        status: StepExecutionStatus::Ok,
        output: Some(output.to_string()),
        error: None,
        started_at: 1,
        finished_at: 2,
    }
}

fn err_step_result(step_id: &str, skill: &str, error: &str) -> StepExecutionResult {
    StepExecutionResult {
        step_id: step_id.to_string(),
        skill: skill.to_string(),
        status: StepExecutionStatus::Error,
        output: None,
        error: Some(error.to_string()),
        started_at: 1,
        finished_at: 2,
    }
}
