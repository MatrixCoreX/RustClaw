use super::{
    action_counts_as_tool_call, action_effect_is_repeatable_for_active_recipe,
    action_observation_boundary, active_tool_event_payload, capture_round_progress_snapshot,
    check_repeat_action_guard, completed_terminal_termination_allows_replay,
    finalize_execute_round_outcome, record_deferred_plan_tail,
    registry_allows_completed_result_reuse, registry_allows_fresh_non_idempotent_repeat,
    registry_allows_repeated_idempotent_action, safe_command_preview,
    successful_structured_observation_satisfies_selector, terminal_poll_after_termination_is_fresh,
    terminal_synthesis_can_skip_remaining_actions, waiting_task_allows_repeated_observation,
};
use crate::agent_engine::action_fingerprint_for_policy;
use crate::agent_engine::support::{
    AnswerVerifierRequiredEvidenceScope, RegistryIdempotencyGuardScope,
};
use claw_core::skill_registry::SkillsRegistry;
use std::sync::{Arc, RwLock};

fn test_policy(registry_idempotency_guard_enabled: bool) -> super::AgentLoopGuardPolicy {
    super::AgentLoopGuardPolicy {
        max_actions_per_turn: 8,
        repeat_action_limit: 1,
        answer_verifier_enforce_required_scope: AnswerVerifierRequiredEvidenceScope::Off,
        registry_idempotency_guard_scope: if registry_idempotency_guard_enabled {
            RegistryIdempotencyGuardScope::All
        } else {
            RegistryIdempotencyGuardScope::Off
        },
        fast_read: Default::default(),
        grounded_summary: Default::default(),
        multi_step_workspace: Default::default(),
        ops_closed_loop: Default::default(),
    }
}

#[test]
fn sequential_execution_future_leaves_stack_space_for_cold_library_initialization() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let task = task_fixture("future-stack-budget");
    let mut loop_state = super::LoopState::new();
    let policy = test_policy(true);
    let actions = Vec::new();
    let future = super::execute_actions_once(
        &state,
        &task,
        "",
        "",
        &actions,
        &mut loop_state,
        &policy,
        None,
        None,
    );
    // Polling and nested cold library initialization also need space in a 4 MiB worker.
    assert!(
        std::mem::size_of_val(&future) <= 256 * 1024,
        "sequential action future occupies {} bytes on its caller",
        std::mem::size_of_val(&future),
    );
}

#[test]
fn action_count_is_an_explicit_replan_boundary_not_a_terminal_drop() {
    let observation = action_observation_boundary(12, 8, 8).expect("soft boundary");
    assert_eq!(observation["state"], "continue");
    assert_eq!(observation["complete"], false);
    assert_eq!(observation["planned_action_count"], 12);
    assert_eq!(observation["executed_action_count"], 8);
    assert_eq!(observation["remaining_action_count"], 4);
    assert_eq!(
        observation["recovery_action"],
        "replan_from_latest_observation"
    );
    assert!(action_observation_boundary(8, 8, 8).is_none());
}

#[test]
fn observation_boundary_preserves_unfinished_machine_action_refs_for_replanning() {
    let mut loop_state = super::LoopState::new();
    loop_state.round_no = 3;
    let remaining = vec![
        crate::AgentAction::CallCapability {
            capability: "web.search_results".to_string(),
            args: serde_json::json!({"query": "must-not-be-copied"}),
        },
        crate::AgentAction::Respond {
            content: "must-not-be-copied".to_string(),
        },
        crate::AgentAction::Think {
            content: "must-not-be-copied".to_string(),
        },
    ];

    record_deferred_plan_tail(
        &mut loop_state,
        &remaining,
        "independent_read_batch_observed",
    );

    assert_eq!(loop_state.task_observations.len(), 1);
    assert_eq!(
        loop_state.task_observations[0]["remaining_action_refs"],
        serde_json::json!(["capability:web.search_results", "respond"])
    );
    assert_eq!(
        loop_state.task_observations[0]["recovery_action"],
        "replan_unfinished_actions_from_latest_observation"
    );
    assert!(loop_state.history_compact[0].contains("capability:web.search_results,respond"));
    assert!(!loop_state.history_compact[0].contains("must-not-be-copied"));
}

fn task_fixture(id: &str) -> crate::ClaimedTask {
    crate::ClaimedTask {
        claim_attempt: 0,
        task_id: id.to_string(),
        user_id: 1,
        chat_id: 2,
        user_key: None,
        channel: "telegram".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: "{}".to_string(),
    }
}

fn successful_step(
    step_id: &str,
    skill: &str,
    output: &str,
) -> crate::executor::StepExecutionResult {
    crate::executor::StepExecutionResult {
        step_id: step_id.to_string(),
        skill: skill.to_string(),
        status: crate::executor::StepExecutionStatus::Ok,
        output: Some(output.to_string()),
        error: None,
        started_at: 0,
        finished_at: 0,
    }
}

#[test]
fn active_tool_event_includes_only_a_redacted_command_preview() {
    let action = crate::AgentAction::CallCapability {
        capability: "terminal.run_command".to_string(),
        args: serde_json::json!({
            "command": "curl https://private.example/?token=secret",
            "user_text": "do not publish this",
        }),
    };

    let payload =
        active_tool_event_payload(&action, 2, 3, 7).expect("capability should emit active event");

    assert_eq!(payload["phase"], "active");
    assert_eq!(payload["round_no"], 2);
    assert_eq!(payload["step_in_round"], 3);
    assert_eq!(payload["global_step"], 7);
    assert_eq!(payload["action_kind"], "call_capability");
    assert_eq!(payload["action_ref"], "terminal.run_command");
    assert_eq!(payload["requested_capability"], "terminal.run_command");
    assert!(payload["tool_or_skill"].is_null());
    assert_eq!(payload["command_preview"], "curl");
    assert!(payload.get("args").is_none());
    assert!(!payload.to_string().contains("private.example"));
    assert!(!payload.to_string().contains("secret"));
    assert!(!payload.to_string().contains("do not publish this"));
}

#[test]
fn active_tool_event_detects_command_args_after_runtime_alias_rewrite() {
    let action = crate::AgentAction::CallSkill {
        skill: "runtime_process_adapter".to_string(),
        args: serde_json::json!({
            "command": "cargo test -p clawd --features private",
        }),
    };

    let payload =
        active_tool_event_payload(&action, 1, 1, 1).expect("skill should emit active event");

    assert_eq!(payload["action_ref"], "runtime_process_adapter");
    assert_eq!(payload["command_preview"], "cargo test");
    assert!(!payload.to_string().contains("--features"));
    assert!(!payload.to_string().contains("private"));
}

#[test]
fn command_preview_keeps_a_safe_executable_and_subcommand_only() {
    assert_eq!(
        safe_command_preview("cargo test -p clawd"),
        Some("cargo test".to_string())
    );
    assert_eq!(
        safe_command_preview("git status --short"),
        Some("git status".to_string())
    );
    assert_eq!(
        safe_command_preview("TOKEN=secret ffmpeg -i private.mp4 output.mp4"),
        Some("ffmpeg".to_string())
    );
}

fn state_with_registry(toml: &str, skills: &[&str]) -> crate::AppState {
    let root = std::env::temp_dir().join(format!(
        "agent-runtime-execution-loop-registry-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).expect("create temp registry dir");
    let path = root.join("skills_registry.toml");
    std::fs::write(&path, toml).expect("write registry");
    let registry = Arc::new(SkillsRegistry::load_from_path(&path).expect("load registry"));
    let _ = std::fs::remove_dir_all(root);
    let mut state = crate::AppState::test_default_with_fixture_provider();
    state.core.skill_views_snapshot = Arc::new(RwLock::new(Arc::new(crate::SkillViewsSnapshot {
        binding: Default::default(),
        registry: Some(registry),
        skills_list: Arc::new(skills.iter().map(|skill| (*skill).to_string()).collect()),
    })));
    state
}

fn registry_governance_fixture() -> &'static str {
    r#"
[[skills]]
name = "config_edit"
enabled = true
kind = "runner"
planner_capabilities = [
  { name = "config.apply", action = "apply_config_change", effect = "mutate", once_per_task = true, dedup_scope = "action", idempotent = false },
]
"#
}

fn filesystem_write_registry_fixture() -> &'static str {
    r#"
[[skills]]
name = "fs_basic"
enabled = true
kind = "runner"
input_schema = { type = "object", properties = { action = { type = "string" }, path = { type = "string" }, content = { type = "string" }, recursive = { type = "boolean" } } }
planner_capabilities = [
  { name = "filesystem.write_text", action = "write_text", effect = "mutate", required = ["path", "content"], risk_level = "high", once_per_task = true, dedup_scope = "args", idempotent = false },
  { name = "filesystem.remove_path", action = "remove_path", effect = "mutate", required = ["path"], optional = ["recursive"], risk_level = "high", once_per_task = true, dedup_scope = "args", idempotent = false },
]
"#
}

fn structured_observation_registry_fixture() -> &'static str {
    r#"
[[skills]]
name = "preview_tool"
enabled = true
kind = "runner"
planner_capabilities = [
  { name = "preview.inspect", action = "inspect", effect = "observe", idempotent = true },
  { name = "preview.capture", action = "capture", effect = "observe", idempotent = false, once_per_task = false, dedup_scope = "args" },
  { name = "preview.apply", action = "apply", effect = "mutate", once_per_task = true, idempotent = false },
]
"#
}

fn idempotent_resume_registry_fixture() -> &'static str {
    r#"
[[skills]]
name = "kb"
enabled = true
kind = "runner"
planner_capabilities = [
  { name = "kb.resume_ingest", action = "resume_ingest", effect = "external", idempotent = true, once_per_task = false, dedup_scope = "args" },
  { name = "kb.ingest", action = "ingest", effect = "external", idempotent = false, once_per_task = true, dedup_scope = "args" },
]
"#
}

fn resource_dedup_registry_fixture() -> &'static str {
    r#"
[[skills]]
name = "preview_tool"
enabled = true
kind = "runner"
input_schema = { type = "object", properties = { prompt = { type = "string" }, output_path = { type = "string" } } }
planner_capabilities = [
  { name = "preview.inspect", action = "inspect", effect = "observe", required = ["prompt"], optional = ["output_path"], risk_level = "low", idempotent = true, dedup_scope = "resource", dedup_fields = ["output_path"] },
]
"#
}

#[test]
fn observed_output_alone_does_not_mark_plan_exhausted_user_visible() {
    let loop_state = super::LoopState::new();
    let snapshot = capture_round_progress_snapshot(&loop_state);
    let outcome = finalize_execute_round_outcome(&loop_state, &snapshot, 1, 1, false, None);
    assert!(outcome.stop_signal.is_none());
}

#[test]
fn explicit_user_visible_output_marks_plan_exhausted() {
    let loop_state = super::LoopState::new();
    let snapshot = capture_round_progress_snapshot(&loop_state);
    let outcome = finalize_execute_round_outcome(&loop_state, &snapshot, 1, 1, true, None);
    assert_eq!(
        outcome.stop_signal.as_deref(),
        Some("plan_exhausted_user_visible")
    );
}

fn step_result(step_id: &str, output: &str) -> crate::executor::StepExecutionResult {
    crate::executor::StepExecutionResult {
        step_id: step_id.to_string(),
        skill: "fixture_observer".to_string(),
        status: crate::executor::StepExecutionStatus::Ok,
        output: Some(output.to_string()),
        error: None,
        started_at: 10,
        finished_at: 20,
    }
}

#[test]
fn duplicate_machine_output_does_not_count_as_round_progress() {
    let mut loop_state = super::LoopState::new();
    loop_state
        .executed_step_results
        .push(step_result("step_1", r#"{"state":"same"}"#));
    let snapshot = capture_round_progress_snapshot(&loop_state);
    loop_state
        .executed_step_results
        .push(step_result("step_2", r#"{"state":"same"}"#));
    loop_state.progress_messages.push("2/3".to_string());

    let outcome = finalize_execute_round_outcome(&loop_state, &snapshot, 1, 1, false, None);

    assert!(outcome.no_progress);
}

#[test]
fn changed_machine_output_counts_as_round_progress() {
    let mut loop_state = super::LoopState::new();
    loop_state
        .executed_step_results
        .push(step_result("step_1", r#"{"state":"pending"}"#));
    let snapshot = capture_round_progress_snapshot(&loop_state);
    loop_state
        .executed_step_results
        .push(step_result("step_2", r#"{"state":"complete"}"#));

    let outcome = finalize_execute_round_outcome(&loop_state, &snapshot, 1, 1, false, None);

    assert!(!outcome.no_progress);
}

#[test]
fn administrator_tool_counter_counts_only_external_calls() {
    assert!(action_counts_as_tool_call(&crate::AgentAction::CallTool {
        tool: "system_basic".to_string(),
        args: serde_json::json!({})
    }));
    assert!(action_counts_as_tool_call(&crate::AgentAction::CallSkill {
        skill: "fs_basic".to_string(),
        args: serde_json::json!({})
    }));
    assert!(action_counts_as_tool_call(
        &crate::AgentAction::CallCapability {
            capability: "fs_basic.read_text_range".to_string(),
            args: serde_json::json!({})
        }
    ));
    assert!(!action_counts_as_tool_call(
        &crate::AgentAction::SynthesizeAnswer {
            evidence_refs: vec!["last_output".to_string()]
        }
    ));
    assert!(!action_counts_as_tool_call(&crate::AgentAction::Respond {
        content: "done".to_string()
    }));
}

#[test]
fn terminal_synthesis_skips_only_placeholder_delivery_suffix() {
    let mut loop_state = super::LoopState::new();
    loop_state.last_publishable_synthesis_output = Some(r#"{"test_status":"OK"}"#.to_string());
    let action = crate::AgentAction::SynthesizeAnswer {
        evidence_refs: vec!["s4".to_string()],
    };

    assert!(terminal_synthesis_can_skip_remaining_actions(
        &action,
        &[
            crate::AgentAction::Think {
                content: "trace".to_string(),
            },
            crate::AgentAction::Respond {
                content: "{{ last_output }}".to_string(),
            },
        ],
        &loop_state,
    ));
}

#[test]
fn terminal_synthesis_skips_non_json_delivery_suffix_for_strict_json_contract() {
    let mut loop_state = super::LoopState::new();
    loop_state.last_publishable_synthesis_output = Some(r#"{"test_status":"OK"}"#.to_string());
    loop_state.output_contract = Some(crate::IntentOutputContract {
        response_shape: crate::OutputResponseShape::Strict,
        ..Default::default()
    });
    let action = crate::AgentAction::SynthesizeAnswer {
        evidence_refs: vec!["s4".to_string()],
    };

    assert!(terminal_synthesis_can_skip_remaining_actions(
        &action,
        &[
            crate::AgentAction::Respond {
                content: "{{ last_output }}".to_string(),
            },
            crate::AgentAction::Respond {
                content: "FILE:/workspace/test_calc_core.py".to_string(),
            },
        ],
        &loop_state,
    ));
}

#[test]
fn terminal_synthesis_does_not_skip_concrete_or_executable_suffix() {
    let mut loop_state = super::LoopState::new();
    loop_state.last_publishable_synthesis_output = Some(r#"{"test_status":"OK"}"#.to_string());
    let action = crate::AgentAction::SynthesizeAnswer {
        evidence_refs: vec!["s4".to_string()],
    };

    assert!(!terminal_synthesis_can_skip_remaining_actions(
        &action,
        &[crate::AgentAction::Respond {
            content: r#"{"test_status":"OK"}"#.to_string(),
        }],
        &loop_state,
    ));
    assert!(!terminal_synthesis_can_skip_remaining_actions(
        &action,
        &[crate::AgentAction::CallTool {
            tool: "fs_basic".to_string(),
            args: serde_json::json!({"action":"read_range"}),
        }],
        &loop_state,
    ));
}

#[test]
fn complete_structured_observation_skips_terminal_discussion_actions() {
    let mut loop_state = super::LoopState::new();
    loop_state.output_contract = Some(crate::IntentOutputContract {
        response_shape: crate::OutputResponseShape::Strict,
        selection: crate::OutputSelectionContract {
            structured_field_selector: Some(
                "checkpoint,diff,failed_verification,repair_attempt,passing_verification,rewind_references"
                    .to_string(),
            ),
            ..Default::default()
        },
        ..Default::default()
    });
    loop_state
        .executed_step_results
        .push(crate::executor::StepExecutionResult {
            step_id: "step_1".to_string(),
            skill: "task_control".to_string(),
            status: crate::executor::StepExecutionStatus::Ok,
            output: Some(
                r#"{"extra":{"checkpoint":{"status":"planned"},"diff":{"status":"planned"},"failed_verification":{"status":"failed"},"repair_attempt":{"attempt":1},"passing_verification":{"status":"passed"},"rewind_references":["checkpoint:1"]}}"#
                    .to_string(),
            ),
            error: None,
            started_at: 0,
            finished_at: 0,
        });
    let current = crate::AgentAction::CallCapability {
        capability: "coding_workflow.preview_repair".to_string(),
        args: serde_json::json!({}),
    };
    let remaining = [
        crate::AgentAction::SynthesizeAnswer {
            evidence_refs: vec!["step_1".to_string()],
        },
        crate::AgentAction::Respond {
            content: "{{ last_output }}".to_string(),
        },
    ];

    assert!(successful_structured_observation_satisfies_selector(
        Some(&crate::agent_engine::AgentRunContext {
            output_contract: Some(crate::IntentOutputContract {
                response_shape: crate::OutputResponseShape::Free,
                ..Default::default()
            }),
            ..Default::default()
        }),
        &loop_state,
        &current,
        &remaining,
    ));
}

#[test]
fn incomplete_structured_observation_keeps_terminal_discussion_actions() {
    let mut loop_state = super::LoopState::new();
    loop_state.output_contract = Some(crate::IntentOutputContract {
        response_shape: crate::OutputResponseShape::Strict,
        selection: crate::OutputSelectionContract {
            structured_field_selector: Some("checkpoint,diff".to_string()),
            ..Default::default()
        },
        ..Default::default()
    });
    loop_state
        .executed_step_results
        .push(crate::executor::StepExecutionResult {
            step_id: "step_1".to_string(),
            skill: "task_control".to_string(),
            status: crate::executor::StepExecutionStatus::Ok,
            output: Some(r#"{"extra":{"checkpoint":{"status":"planned"}}}"#.to_string()),
            error: None,
            started_at: 0,
            finished_at: 0,
        });

    assert!(!successful_structured_observation_satisfies_selector(
        None,
        &loop_state,
        &crate::AgentAction::CallCapability {
            capability: "coding_workflow.preview_repair".to_string(),
            args: serde_json::json!({}),
        },
        &[crate::AgentAction::SynthesizeAnswer {
            evidence_refs: vec!["step_1".to_string()],
        }],
    ));
}

#[test]
fn completed_structured_observation_does_not_skip_a_different_target() {
    let state = state_with_registry(structured_observation_registry_fixture(), &["preview_tool"]);
    let task = task_fixture("task-distinct-observation");
    let policy = test_policy(true);
    let mut loop_state = super::LoopState::new();
    loop_state.output_contract = Some(crate::IntentOutputContract {
        response_shape: crate::OutputResponseShape::Strict,
        selection: crate::OutputSelectionContract {
            structured_field_selector: Some("provider,model".to_string()),
            ..Default::default()
        },
        ..Default::default()
    });
    loop_state
        .executed_step_results
        .push(crate::executor::StepExecutionResult {
            step_id: "step_1".to_string(),
            skill: "preview_tool".to_string(),
            status: crate::executor::StepExecutionStatus::Ok,
            output: Some(r#"{"extra":{"provider":"example","model":"v1"}}"#.to_string()),
            error: None,
            started_at: 0,
            finished_at: 0,
        });

    let previous = crate::AgentAction::CallCapability {
        capability: "preview.inspect".to_string(),
        args: serde_json::json!({"target": "first"}),
    };
    let next = crate::AgentAction::CallCapability {
        capability: "preview.inspect".to_string(),
        args: serde_json::json!({"target": "second"}),
    };
    loop_state
        .successful_action_fingerprints
        .insert(action_fingerprint_for_policy(&state, &policy, &previous), 1);
    let fingerprint = action_fingerprint_for_policy(&state, &policy, &next);
    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &next,
            &fingerprint,
            2,
        ),
        None
    );
}

#[test]
fn completed_structured_observation_does_not_skip_mutating_capability() {
    let state = state_with_registry(structured_observation_registry_fixture(), &["preview_tool"]);
    let task = task_fixture("task-distinct-effect");
    let policy = test_policy(true);
    let mut loop_state = super::LoopState::new();
    loop_state.output_contract = Some(crate::IntentOutputContract {
        response_shape: crate::OutputResponseShape::Strict,
        selection: crate::OutputSelectionContract {
            structured_field_selector: Some("provider,model".to_string()),
            ..Default::default()
        },
        ..Default::default()
    });
    loop_state
        .executed_step_results
        .push(crate::executor::StepExecutionResult {
            step_id: "step_1".to_string(),
            skill: "preview_tool".to_string(),
            status: crate::executor::StepExecutionStatus::Ok,
            output: Some(r#"{"extra":{"provider":"example","model":"v1"}}"#.to_string()),
            error: None,
            started_at: 0,
            finished_at: 0,
        });

    let action = crate::AgentAction::CallCapability {
        capability: "preview.apply".to_string(),
        args: serde_json::json!({}),
    };
    let fingerprint = action_fingerprint_for_policy(&state, &policy, &action);
    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &action,
            &fingerprint,
            2,
        ),
        None
    );
}

#[test]
fn active_recipe_allows_repeating_successful_observe_effect() {
    let recipe = crate::execution_recipe::ExecutionRecipeRuntimeState::from_spec(
        crate::execution_recipe::ExecutionRecipeSpec {
            kind: crate::execution_recipe::ExecutionRecipeKind::OpsClosedLoop,
            inspect_first: true,
            validation_required: true,
            max_repairs: 2,
            ..Default::default()
        },
    );
    assert!(action_effect_is_repeatable_for_active_recipe(
        recipe,
        crate::execution_recipe::ActionEffect::observe(),
    ));
    assert!(action_effect_is_repeatable_for_active_recipe(
        recipe,
        crate::execution_recipe::ActionEffect::validate(),
    ));
    assert!(!action_effect_is_repeatable_for_active_recipe(
        recipe,
        crate::execution_recipe::ActionEffect::mutate(),
    ));
}

#[test]
fn done_recipe_does_not_allow_repeating_successful_observe_effect() {
    let mut recipe = crate::execution_recipe::ExecutionRecipeRuntimeState::from_spec(
        crate::execution_recipe::ExecutionRecipeSpec {
            kind: crate::execution_recipe::ExecutionRecipeKind::OpsClosedLoop,
            inspect_first: true,
            validation_required: true,
            max_repairs: 2,
            ..Default::default()
        },
    );
    recipe.phase = crate::execution_recipe::ExecutionRecipePhase::Done;
    assert!(!action_effect_is_repeatable_for_active_recipe(
        recipe,
        crate::execution_recipe::ActionEffect::observe(),
    ));
}

#[test]
fn waiting_task_allows_repeated_observation_without_active_recipe() {
    let mut loop_state = super::LoopState::new();
    loop_state.task_lifecycle = Some(serde_json::json!({"state": "waiting"}));

    assert!(waiting_task_allows_repeated_observation(
        &loop_state,
        crate::execution_recipe::ActionEffect::observe(),
    ));
    assert!(!waiting_task_allows_repeated_observation(
        &loop_state,
        crate::execution_recipe::ActionEffect::mutate(),
    ));
}

#[test]
fn waiting_repeat_guard_relies_on_stagnation_instead_of_repeat_limit() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let task = task_fixture("task-waiting-repeat-observe");
    let mut loop_state = super::LoopState::new();
    loop_state.task_lifecycle = Some(serde_json::json!({"state": "background"}));
    let action = crate::AgentAction::CallSkill {
        skill: "git_basic".to_string(),
        args: serde_json::json!({"action": "status"}),
    };
    let policy = test_policy(false);
    let fingerprint = action_fingerprint_for_policy(&state, &policy, &action);
    loop_state
        .successful_action_fingerprints
        .insert(fingerprint.clone(), 1);

    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &action,
            &fingerprint,
            1,
        ),
        None
    );
    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &action,
            &fingerprint,
            2,
        ),
        None
    );
}

#[test]
fn repeat_guard_allows_repeated_respond_delivery() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let task = task_fixture("task-repeat-respond");
    let mut loop_state = super::LoopState::new();
    let action = crate::AgentAction::Respond {
        content: "final answer".to_string(),
    };
    let fingerprint = "respond:final answer".to_string();
    loop_state
        .successful_action_fingerprints
        .insert(fingerprint.clone(), 1);
    let policy = test_policy(false);

    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &action,
            &fingerprint,
            1,
        ),
        None
    );
}

#[test]
fn repeat_guard_reuses_prior_idempotent_capability_result_instead_of_losing_dependency() {
    let state = state_with_registry(structured_observation_registry_fixture(), &["preview_tool"]);
    let task = task_fixture("task-repeat-result");
    let mut loop_state = super::LoopState::new();
    let action = crate::AgentAction::CallCapability {
        capability: "preview.inspect".to_string(),
        args: serde_json::json!({"action": "inspect"}),
    };
    let policy = test_policy(true);
    let fingerprint = action_fingerprint_for_policy(&state, &policy, &action);
    loop_state
        .successful_action_fingerprints
        .insert(fingerprint.clone(), 1);
    let mut result = claw_core::capability_result::CapabilityResultEnvelope::ok(
        "preview.inspect",
        Some("inspect".to_string()),
        serde_json::json!({"output": {"status": "observed"}}),
    );
    result.provenance = serde_json::json!({
        "task_id": task.task_id,
        "action_fingerprint": fingerprint,
    });
    loop_state.capability_results.push(result);

    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &action,
            &fingerprint,
            1,
        )
        .as_deref(),
        Some("completed_action_result_reused")
    );
    assert!(loop_state
        .output_vars
        .get("agent_loop.repeat_completed_result")
        .is_some_and(|value| value.contains("evidence:capability_result:")));
    assert!(loop_state.task_observations.iter().any(|observation| {
        observation
            .get("observation_kind")
            .and_then(serde_json::Value::as_str)
            == Some("completed_action_result_reused")
    }));
}

#[test]
fn repeat_guard_executes_non_idempotent_non_once_action_again_instead_of_reusing_result() {
    let state = state_with_registry(structured_observation_registry_fixture(), &["preview_tool"]);
    let task = task_fixture("task-repeat-non-idempotent");
    let mut loop_state = super::LoopState::new();
    let action = crate::AgentAction::CallCapability {
        capability: "preview.capture".to_string(),
        args: serde_json::json!({"action": "capture"}),
    };
    let policy = test_policy(true);
    let fingerprint = action_fingerprint_for_policy(&state, &policy, &action);
    loop_state
        .successful_action_fingerprints
        .insert(fingerprint.clone(), 1);
    let mut result = claw_core::capability_result::CapabilityResultEnvelope::ok(
        "preview.capture",
        Some("capture".to_string()),
        serde_json::json!({"output": {"artifact": "first"}}),
    );
    result.provenance = serde_json::json!({
        "task_id": task.task_id,
        "action_fingerprint": fingerprint,
    });
    loop_state.capability_results.push(result);

    assert!(registry_allows_fresh_non_idempotent_repeat(&state, &action));
    assert!(!registry_allows_completed_result_reuse(&state, &action));
    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &action,
            &fingerprint,
            2,
        ),
        None
    );
    assert!(loop_state
        .output_vars
        .get("agent_loop.repeat_completed_result")
        .is_none());
    assert!(loop_state
        .history_compact
        .iter()
        .any(|entry| { entry.contains("non_idempotent_action_requires_fresh_execution") }));
}

#[test]
fn repeat_guard_does_not_reuse_non_idempotent_once_per_task_result() {
    let state = state_with_registry(structured_observation_registry_fixture(), &["preview_tool"]);
    let task = task_fixture("task-repeat-once-per-task");
    let mut loop_state = super::LoopState::new();
    let action = crate::AgentAction::CallCapability {
        capability: "preview.apply".to_string(),
        args: serde_json::json!({"action": "apply"}),
    };
    let policy = test_policy(true);
    let fingerprint = action_fingerprint_for_policy(&state, &policy, &action);
    loop_state
        .successful_action_fingerprints
        .insert(fingerprint.clone(), 1);
    let mut result = claw_core::capability_result::CapabilityResultEnvelope::ok(
        "preview.apply",
        Some("apply".to_string()),
        serde_json::json!({"output": {"status": "applied"}}),
    );
    result.provenance = serde_json::json!({
        "task_id": task.task_id,
        "action_fingerprint": fingerprint,
    });
    loop_state.capability_results.push(result);

    assert!(!registry_allows_fresh_non_idempotent_repeat(
        &state, &action
    ));
    assert!(!registry_allows_completed_result_reuse(&state, &action));
    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &action,
            &fingerprint,
            2,
        )
        .as_deref(),
        Some("repeat_completed_action")
    );
    assert!(loop_state
        .output_vars
        .get("agent_loop.repeat_completed_result")
        .is_none());
}

#[test]
fn repeat_guard_blocks_identical_non_respond_after_limit() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let task = task_fixture("task-repeat-run-cmd");
    let mut loop_state = super::LoopState::new();
    let action = crate::AgentAction::CallSkill {
        skill: "run_cmd".to_string(),
        args: serde_json::json!({"command": "pwd"}),
    };
    let fingerprint = "skill:run_cmd:{\"command\":\"pwd\"}".to_string();
    let policy = test_policy(false);

    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &action,
            &fingerprint,
            1,
        ),
        None
    );
    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &action,
            &fingerprint,
            2,
        )
        .as_deref(),
        Some("repeat_action_limit")
    );
}

#[test]
fn repeat_guard_allows_registry_declared_idempotent_resume_action() {
    let state = state_with_registry(idempotent_resume_registry_fixture(), &["kb"]);
    let task = task_fixture("task-repeat-idempotent-resume");
    let mut loop_state = super::LoopState::new();
    let action = crate::AgentAction::CallCapability {
        capability: "kb.resume_ingest".to_string(),
        args: serde_json::json!({"job_id": "kb-job-1"}),
    };
    let policy = test_policy(true);
    let fingerprint = action_fingerprint_for_policy(&state, &policy, &action);
    loop_state
        .successful_action_fingerprints
        .insert(fingerprint.clone(), 1);

    assert!(registry_allows_repeated_idempotent_action(&state, &action));
    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &action,
            &fingerprint,
            2,
        ),
        None
    );
}

#[test]
fn registry_idempotency_does_not_override_once_per_task() {
    let state = state_with_registry(idempotent_resume_registry_fixture(), &["kb"]);
    let action = crate::AgentAction::CallCapability {
        capability: "kb.ingest".to_string(),
        args: serde_json::json!({"path": "docs"}),
    };

    assert!(!registry_allows_repeated_idempotent_action(&state, &action));
}

#[test]
fn repeat_guard_allows_observed_terminal_termination_replay() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let task = task_fixture("task-repeat-terminal-terminate");
    let mut loop_state = super::LoopState::new();
    loop_state.executed_step_results.push(successful_step(
        "step_1",
        "run_cmd",
        r#"{"schema_version":1,"session_id":"session-1","status":"running"}"#,
    ));
    loop_state.executed_step_results.push(successful_step(
        "step_2",
        "run_cmd",
        r#"{"schema_version":1,"action":"terminal_terminate","status":"ok","data":{"termination_requested":true}}"#,
    ));
    let action = crate::AgentAction::CallSkill {
        skill: "run_cmd".to_string(),
        args: serde_json::json!({
            "action": "terminal_terminate",
            "session_id": "session-1"
        }),
    };
    let policy = test_policy(true);
    let fingerprint = action_fingerprint_for_policy(&state, &policy, &action);
    loop_state
        .successful_action_fingerprints
        .insert(fingerprint.clone(), 1);

    assert!(completed_terminal_termination_allows_replay(
        &state,
        &loop_state,
        &action
    ));
    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &action,
            &fingerprint,
            3,
        ),
        None
    );

    loop_state.executed_step_results.push(successful_step(
        "step_3",
        "run_cmd",
        r#"{"schema_version":1,"action":"terminal_terminate","status":"ok","data":{"termination_requested":false,"already_terminal":true}}"#,
    ));
    loop_state
        .successful_action_fingerprints
        .insert(fingerprint.clone(), 2);
    assert!(!completed_terminal_termination_allows_replay(
        &state,
        &loop_state,
        &action
    ));
    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &action,
            &fingerprint,
            4,
        )
        .as_deref(),
        Some("repeat_action_limit")
    );
}

#[test]
fn repeat_guard_allows_one_fresh_terminal_poll_after_termination() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let task = task_fixture("task-repeat-terminal-poll-after-terminate");
    let mut loop_state = super::LoopState::new();
    let first_poll = r#"{"schema_version":1,"session_id":"session-1","status":"running","page":{"cursor":0,"end_byte":0}}"#;
    loop_state
        .executed_step_results
        .push(successful_step("step_1", "run_cmd", first_poll));
    loop_state.executed_step_results.push(successful_step(
        "step_2",
        "run_cmd",
        r#"{"schema_version":1,"action":"terminal_terminate","status":"ok","data":{"termination_requested":true}}"#,
    ));
    let action = crate::AgentAction::CallSkill {
        skill: "run_cmd".to_string(),
        args: serde_json::json!({
            "action": "terminal_poll",
            "session_id": "session-1"
        }),
    };
    let policy = test_policy(true);
    let fingerprint = action_fingerprint_for_policy(&state, &policy, &action);
    loop_state
        .successful_action_fingerprints
        .insert(fingerprint.clone(), 1);

    assert!(terminal_poll_after_termination_is_fresh(
        &state,
        &loop_state,
        &action
    ));
    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &action,
            &fingerprint,
            3,
        ),
        None
    );

    loop_state.executed_step_results.push(successful_step(
        "step_3",
        "run_cmd",
        r#"{"schema_version":1,"session_id":"session-1","status":"failed","reason_code":"pty_terminated","page":{"cursor":0,"end_byte":0}}"#,
    ));
    assert!(!terminal_poll_after_termination_is_fresh(
        &state,
        &loop_state,
        &action
    ));
    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &action,
            &fingerprint,
            4,
        )
        .as_deref(),
        Some("repeat_action_limit")
    );
}

#[test]
fn repeat_guard_blocks_exact_failed_action_before_runner_reentry() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let task = task_fixture("task-repeat-failed-action");
    let mut loop_state = super::LoopState::new();
    let action = crate::AgentAction::CallSkill {
        skill: "example_skill".to_string(),
        args: serde_json::json!({"action": "preview", "value": 7}),
    };
    let policy = test_policy(false);
    let fingerprint = action_fingerprint_for_policy(&state, &policy, &action);
    loop_state
        .failed_action_fingerprints
        .insert(fingerprint.clone(), 1);

    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &action,
            &fingerprint,
            2,
        )
        .as_deref(),
        Some("repeat_failed_action")
    );
    let signal: serde_json::Value = serde_json::from_str(
        loop_state
            .output_vars
            .get("agent_loop.repeat_failed_action")
            .expect("machine repeat guard signal"),
    )
    .expect("valid machine signal");
    assert_eq!(
        signal
            .get("status_code")
            .and_then(serde_json::Value::as_str),
        Some("repeat_failed_action_blocked")
    );
}

#[test]
fn repeat_guard_blocks_identical_successful_observe_outside_active_recipe() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let task = task_fixture("task-repeat-observe");
    let mut loop_state = super::LoopState::new();
    let action = crate::AgentAction::CallSkill {
        skill: "git_basic".to_string(),
        args: serde_json::json!({"action": "status"}),
    };
    let policy = test_policy(false);
    let fingerprint = action_fingerprint_for_policy(&state, &policy, &action);
    loop_state
        .successful_action_fingerprints
        .insert(fingerprint.clone(), 1);

    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &action,
            &fingerprint,
            1,
        )
        .as_deref(),
        Some("structured_observation_already_ready")
    );
}

#[test]
fn resource_dedup_blocks_same_resource_but_allows_distinct_resources() {
    let state = state_with_registry(resource_dedup_registry_fixture(), &["preview_tool"]);
    let task = task_fixture("task-resource-dedup");
    let policy = test_policy(true);
    let first = crate::AgentAction::CallCapability {
        capability: "preview.inspect".to_string(),
        args: serde_json::json!({
            "prompt": "first description",
            "output_path": "out/a.bin"
        }),
    };
    let same_resource = crate::AgentAction::CallCapability {
        capability: "preview.inspect".to_string(),
        args: serde_json::json!({
            "prompt": "rewritten description",
            "output_path": "out/a.bin"
        }),
    };
    let different_resource = crate::AgentAction::CallCapability {
        capability: "preview.inspect".to_string(),
        args: serde_json::json!({
            "prompt": "first description",
            "output_path": "out/b.bin"
        }),
    };
    let first_fingerprint = action_fingerprint_for_policy(&state, &policy, &first);
    let same_fingerprint = action_fingerprint_for_policy(&state, &policy, &same_resource);
    let different_fingerprint = action_fingerprint_for_policy(&state, &policy, &different_resource);

    assert_eq!(first_fingerprint, same_fingerprint);
    assert_ne!(first_fingerprint, different_fingerprint);

    let mut loop_state = super::LoopState::new();
    loop_state
        .successful_action_fingerprints
        .insert(first_fingerprint, 1);
    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &same_resource,
            &same_fingerprint,
            1,
        )
        .as_deref(),
        Some("structured_observation_already_ready")
    );
    assert_eq!(
        loop_state.rollout_attribution[0].dedup_scope.as_deref(),
        Some("resource")
    );
    assert_eq!(
        loop_state.rollout_attribution[0].reason_code.as_deref(),
        Some("registry_idempotency_repeat_observation_ready")
    );

    let missing_resource_a = crate::AgentAction::CallCapability {
        capability: "preview.inspect".to_string(),
        args: serde_json::json!({"prompt": "first description"}),
    };
    let missing_resource_b = crate::AgentAction::CallCapability {
        capability: "preview.inspect".to_string(),
        args: serde_json::json!({"prompt": "rewritten description"}),
    };
    assert_ne!(
        action_fingerprint_for_policy(&state, &policy, &missing_resource_a),
        action_fingerprint_for_policy(&state, &policy, &missing_resource_b)
    );
}

#[test]
fn registry_idempotency_guard_records_repeat_block_attribution() {
    let state = state_with_registry(registry_governance_fixture(), &["config_edit"]);
    let task = task_fixture("task-registry-repeat");
    let mut loop_state = super::LoopState::new();
    let action = crate::AgentAction::CallSkill {
        skill: "config_edit".to_string(),
        args: serde_json::json!({
            "action": "apply_config_change",
            "field_path": "skills.a",
            "value": true
        }),
    };
    let fingerprint = "skill:config_edit:action:apply_config_change".to_string();
    loop_state
        .successful_action_fingerprints
        .insert(fingerprint.clone(), 1);
    let policy = test_policy(true);

    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &action,
            &fingerprint,
            1,
        )
        .as_deref(),
        Some("repeat_completed_action")
    );

    let attribution = loop_state
        .rollout_attribution
        .first()
        .expect("registry attribution");
    assert_eq!(attribution.switch_name, "registry_idempotency_guard_scope");
    assert_eq!(attribution.event, "registry_idempotency_guard_block");
    assert_eq!(
        attribution.reason_code.as_deref(),
        Some("registry_idempotency_repeat_completed_action")
    );
    assert_eq!(attribution.skill.as_deref(), Some("config_edit"));
    assert_eq!(attribution.action.as_deref(), Some("apply_config_change"));
    assert_eq!(attribution.dedup_scope.as_deref(), Some("action"));
    assert_eq!(
        attribution.fingerprint.as_deref(),
        Some(fingerprint.as_str())
    );
    assert_eq!(attribution.repeat_count, Some(1));
    assert_eq!(
        attribution
            .boundary_context
            .as_ref()
            .and_then(|value| value.pointer("/decision_source"))
            .and_then(serde_json::Value::as_str),
        Some("safety_policy")
    );
}

#[test]
fn registry_args_dedup_allows_multiple_distinct_filesystem_writes() {
    let state = state_with_registry(filesystem_write_registry_fixture(), &["fs_basic"]);
    let task = task_fixture("task-registry-write-multiple-files");
    let mut loop_state = super::LoopState::new();
    let first = crate::AgentAction::CallTool {
        tool: "fs_basic".to_string(),
        args: serde_json::json!({
            "action": "write_text",
            "path": "run/nl_eval_tmp/a.py",
            "content": "A"
        }),
    };
    let second = crate::AgentAction::CallTool {
        tool: "fs_basic".to_string(),
        args: serde_json::json!({
            "action": "write_text",
            "path": "run/nl_eval_tmp/b.py",
            "content": "B"
        }),
    };
    let policy = test_policy(true);
    let first_fingerprint = action_fingerprint_for_policy(&state, &policy, &first);
    let second_fingerprint = action_fingerprint_for_policy(&state, &policy, &second);

    assert_ne!(first_fingerprint, second_fingerprint);
    assert!(first_fingerprint.contains("run/nl_eval_tmp/a.py"));
    assert!(second_fingerprint.contains("run/nl_eval_tmp/b.py"));

    loop_state
        .successful_action_fingerprints
        .insert(first_fingerprint, 1);

    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &second,
            &second_fingerprint,
            2,
        ),
        None
    );
    assert!(loop_state.rollout_attribution.is_empty());
}

#[test]
fn registry_args_dedup_allows_removing_multiple_distinct_paths() {
    let state = state_with_registry(filesystem_write_registry_fixture(), &["fs_basic"]);
    let task = task_fixture("task-registry-remove-multiple-paths");
    let mut loop_state = super::LoopState::new();
    let first = crate::AgentAction::CallCapability {
        capability: "filesystem.remove_path".to_string(),
        args: serde_json::json!({"path": "tmp/first", "recursive": true}),
    };
    let second = crate::AgentAction::CallCapability {
        capability: "filesystem.remove_path".to_string(),
        args: serde_json::json!({"path": "tmp/second", "recursive": true}),
    };
    let policy = test_policy(true);
    let first_fingerprint = action_fingerprint_for_policy(&state, &policy, &first);
    let second_fingerprint = action_fingerprint_for_policy(&state, &policy, &second);

    assert_ne!(first_fingerprint, second_fingerprint);
    loop_state
        .successful_action_fingerprints
        .insert(first_fingerprint, 1);
    assert_eq!(
        check_repeat_action_guard(
            &state,
            &task,
            &mut loop_state,
            &policy,
            &second,
            &second_fingerprint,
            2,
        ),
        None
    );
}
