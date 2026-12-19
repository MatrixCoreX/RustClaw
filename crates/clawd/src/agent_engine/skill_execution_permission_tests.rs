use super::preflight_permission_decision;
use super::tests::{install_test_registry, test_state};

#[test]
fn preflight_permission_decision_uses_registry_policy() {
    let state = test_state();
    install_test_registry(
        &state,
        r#"
[[skills]]
name = "run_cmd"
enabled = true
kind = "builtin"
planner_kind = "tool"
risk_level = "high"
requires_confirmation = true
side_effect = true
timeout_seconds = 60
input_schema = { type = "object", properties = { command = { type = "string" } } }
planner_capabilities = [
  { name = "system.run_command", effect = "external", required = ["command"], risk_level = "high", once_per_task = true, idempotent = false, dedup_scope = "action", execution_mode = "async_preferred", async_adapter_kind = "local_process_poll", subprocess = true },
]
"#,
        &["run_cmd"],
    );
    let args = serde_json::json!({"command": "ls"});

    let permission = preflight_permission_decision(
        &state,
        "run_cmd",
        &args,
        "registry_policy_probe",
        "registry_policy_probe",
    );

    assert_eq!(permission["risk_level"], serde_json::json!("high"));
    assert_eq!(permission["decision"], serde_json::json!("deny"));
    assert_eq!(permission["needs_confirmation"], true);
    assert_eq!(permission["action_effect"], serde_json::json!("observe"));
    assert_eq!(permission["canonical_skill"], serde_json::json!("run_cmd"));
    assert_eq!(
        permission.pointer("/command_policy/policy_authority"),
        Some(&serde_json::json!("planner_structured_args"))
    );
    assert_eq!(
        permission.pointer("/command_policy/effect"),
        Some(&serde_json::json!("observe"))
    );
    assert_eq!(
        permission
            .pointer("/registry_policy/available")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        permission
            .pointer("/registry_policy/once_per_task")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        permission
            .pointer("/registry_policy/dedup_scope")
            .and_then(serde_json::Value::as_str),
        Some("action")
    );
    assert_eq!(
        permission
            .pointer("/registry_policy/idempotent")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    assert_eq!(
        permission
            .pointer("/capability_policy/isolation_profile")
            .and_then(serde_json::Value::as_str),
        Some("remote_executor")
    );
    assert_eq!(
        permission
            .pointer("/capability_policy/network_access")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        permission
            .pointer("/capability_policy/filesystem_write")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    assert_eq!(
        permission
            .pointer("/capability_policy/external_publish")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        permission
            .pointer("/capability_policy/credential_access")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    assert_eq!(
        permission
            .pointer("/capability_policy/execution_mode")
            .and_then(serde_json::Value::as_str),
        Some("async_preferred")
    );
    assert_eq!(
        permission
            .pointer("/capability_policy/timeout_class")
            .and_then(serde_json::Value::as_str),
        Some("long_tail")
    );
    assert_eq!(
        permission
            .pointer("/capability_policy/timeout_seconds")
            .and_then(serde_json::Value::as_u64),
        Some(60)
    );
    assert_eq!(
        permission
            .pointer("/capability_policy/cancellation_mode")
            .and_then(serde_json::Value::as_str),
        Some("task_token_and_async_adapter")
    );
    assert_eq!(
        permission.pointer("/capability_policy/permission_scopes"),
        Some(&serde_json::json!([
            "network",
            "external_publish",
            "subprocess"
        ]))
    );
    assert_eq!(
        permission
            .pointer("/capability_policy/evidence_contract")
            .and_then(serde_json::Value::as_str),
        Some("capability_result_envelope_v1")
    );
    assert_eq!(
        permission
            .pointer("/capability_policy/hook_contract")
            .and_then(serde_json::Value::as_str),
        Some("pre_and_post_tool_use_v1")
    );
    assert_eq!(
        permission
            .pointer("/sandbox_profile")
            .and_then(serde_json::Value::as_str),
        Some("remote_executor")
    );
    assert_eq!(
        permission
            .pointer("/sandbox/source")
            .and_then(serde_json::Value::as_str),
        Some("registry_capability_policy")
    );
    assert_eq!(
        permission
            .pointer("/sandbox/network_access")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        permission
            .pointer("/workspace_scope/scope")
            .and_then(serde_json::Value::as_str),
        Some("unspecified")
    );
    assert_eq!(
        permission
            .pointer("/workspace_scope/untrusted_path_present")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
}

#[tokio::test]
async fn sandbox_denial_records_failed_dispatch_before_confirmation() {
    assert_undispatched_denial(false).await;
}

#[tokio::test]
async fn stale_skill_denial_preserves_prior_receipt_without_approval() {
    assert_undispatched_denial(true).await;
}

async fn assert_undispatched_denial(deny_access: bool) {
    use serde_json::json;

    let mut state = test_state();
    if deny_access {
        let config = claw_core::config::ToolsConfig {
            deny: vec!["skill:run_cmd".into()],
            ..Default::default()
        };
        state.skill_rt.tools_policy =
            std::sync::Arc::new(crate::ToolsPolicy::from_config(&config).unwrap());
    }
    install_test_registry(
        &state,
        r#"
[[skills]]
name = "run_cmd"
enabled = true
kind = "builtin"
planner_kind = "tool"
risk_level = "high"
requires_confirmation = true
side_effect = true
timeout_seconds = 60
input_schema = { type = "object", properties = { command = { type = "string" } } }
planner_capabilities = [
  { name = "system.run_command", action = "run_command", effect = "mutate", required = ["command"], risk_level = "high", subprocess = true, privilege_escalation = true },
]
"#,
        &["run_cmd"],
    );
    let task = super::tests::test_task();
    let args = json!({"action":"run_command","command":"python3 -m unittest discover"});
    let action = crate::AgentAction::CallCapability {
        capability: "system.run_command".to_string(),
        args: args.clone(),
    };
    let mut loop_state = super::LoopState::new();
    loop_state
        .executed_step_results
        .push(crate::executor::StepExecutionResult {
            step_id: "step_1".into(),
            skill: "fixture_write".into(),
            status: crate::executor::StepExecutionStatus::Ok,
            output: Some("prior-receipt".into()),
            error: None,
            started_at: 1,
            finished_at: 2,
        });
    let outcome = super::execute_prepared_skill_action(
        &state,
        &task,
        "verify changes",
        "verify changes",
        std::slice::from_ref(&action),
        &[],
        &mut loop_state,
        &super::tests::test_policy(),
        0,
        &action,
        Some("system.run_command"),
        "denied-command",
        2,
        1,
        "run_cmd",
        "run_cmd",
        &args,
        args.clone(),
        None,
        None,
        None,
        "command".to_string(),
        "call_capability",
    )
    .await
    .expect("host policy produces a recorded step result");

    assert_eq!(
        outcome.stop_signal.as_deref(),
        Some("recoverable_failure_continue_round")
    );
    let step = loop_state
        .executed_step_results
        .last()
        .expect("recorded denied step");
    let error =
        crate::skills::parse_structured_skill_error(step.error.as_deref().unwrap()).unwrap();
    assert_eq!(loop_state.executed_step_results.len(), 2);
    assert_eq!(
        loop_state.executed_step_results[0].output.as_deref(),
        Some("prior-receipt")
    );
    assert!(!outcome.ended_with_user_visible_output);
    if deny_access {
        assert_eq!(error.error_code, "skill_policy_denied");
        assert_eq!(error.extra.unwrap()["retryable"], false);
        let metadata = super::preflight_failure_metadata(step.error.as_deref().unwrap());
        assert_eq!(metadata.reason, "skill_policy_denied");
        assert!(metadata
            .retry_instruction
            .contains("approval_eligible=false"));
    } else {
        assert_eq!(error.error_code, "sandbox_policy_denied");
        assert_eq!(
            error.extra.unwrap()["reason_code"],
            "sandbox_workspace_privilege_denied"
        );
    }
    let result = loop_state
        .capability_results
        .last()
        .expect("host preflight receipt");
    assert_eq!(
        result.provenance["host_execution"]["execution_dispatched"],
        false
    );
    assert_eq!(
        result.provenance["host_execution"]["side_effect_applied"],
        false
    );
    assert!(!loop_state
        .task_observations
        .iter()
        .any(|entry| entry["stage"] == "permission_request"));
}
