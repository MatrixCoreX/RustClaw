use super::*;
const TEMPLATE: &str =
    include_str!("../../../../../prompts/layers/overlays/native_turn_context.md");

#[test]
fn projection_keeps_inputs_and_recovers_contracts_on_later_turns() {
    let mut sections = Sections {
        observations: false,
        child_contract: false,
        materialized: false,
        handoff: false,
        delegated: false,
    };
    let first = sections.project(TEMPLATE);
    assert!(first.len() + 2500 < TEMPLATE.len());
    for field in [
        "__USER_REQUEST__",
        "__LAST_ROUND_OUTPUT__",
        "__ATTEMPT_LEDGER__",
        "__GOAL__",
        "__HISTORY_COMPACT__",
    ] {
        assert!(first.contains(field));
    }
    assert!(!first.contains("completed_action_result_reused"));
    assert!(!first.contains("child_result_contract_v1"));
    assert!(!first.contains("read_only_child_review_v1"));
    assert!(!first.contains("projection=identity"));
    sections.observations = true;
    sections.child_contract = true;
    sections.handoff = true;
    let restored = sections.project(TEMPLATE);
    assert!(restored.contains("completed_action_result_reused"));
    assert!(restored.contains("child_result_contract_v1"));
    assert!(restored.contains("projection=identity"));
    assert!(restored.contains("read_only_child_review_v1"));
    assert!(restored.contains("verified_change_handoff_v1"));
    let incomplete = "keep <!-- context:materialized -->everything";
    assert_eq!(sections.project(incomplete), incomplete);
}

#[test]
fn rejected_pre_dispatch_types_reach_the_parent_without_raw_arguments() {
    let mut state = LoopState::new();
    state
        .executed_step_results
        .push(crate::executor::StepExecutionResult {
            step_id: "step_1".into(),
            skill: "subagent".into(),
            status: crate::executor::StepExecutionStatus::Error,
            output: Some(
                serde_json::json!({"owner_layer":"subagent_runtime",
            "error_code":"subagent_argument_constraints_invalid",
            "failure_phase":"pre_dispatch","input_revision":state.conversation_input_revision,
            "provider_called":false,"side_effect_applied":false,"extra":"untrusted",
            "field_issues":[{"reason":"enum_value_incompatible_with_capability_type",
            "path":"/children/0/properties/line/enum","expected_type":"integer",
            "suggested_enum":[25],"raw":"untrusted"},
            {"reason":"expected_numeric_keyword","path":"/children/1/properties/count/minimum",
            "expected_type":"number","suggested_value":7,"raw":"untrusted"},
            {"reason":"expected_numeric_keyword","path":"/children/1/properties/count/maximum",
            "expected_type":"number","suggested_value":"untrusted"}]})
                .to_string(),
            ),
            error: None,
            started_at: 0,
            finished_at: 0,
        });
    let mut prompt = String::new();
    append_scope_repair(&mut prompt, &state);
    assert!(prompt.contains("child_scope_repair_v1="));
    assert!(prompt.contains(r#""suggested_enum":[25]"#));
    assert!(prompt.contains(r#""suggested_value":7"#));
    assert!(prompt.contains("/count/maximum"));
    assert!(!prompt.contains("untrusted"));
    state.conversation_input_revision += 1;
    prompt.clear();
    append_scope_repair(&mut prompt, &state);
    assert!(prompt.is_empty());
}

#[test]
fn initial_binding_does_not_enable_recovery_instructions() {
    let mut state = LoopState::new();
    state.round_no = 1;
    state.conversation_input_revision = 1;
    state.conversation_execution_epoch = 1;
    assert!(!Sections::new(&state, None, false, false).observations);
    state.conversation_input_revision = 2;
    assert!(Sections::new(&state, None, false, false).observations);
    state.conversation_input_revision = 1;
    state
        .task_observations
        .push(serde_json::json!({"error_code":"fixture"}));
    assert!(Sections::new(&state, None, false, false).observations);
}

#[test]
fn ordinary_rounds_do_not_pay_for_delegated_result_instructions() {
    let mut state = LoopState::new();
    state.round_no = 2;
    let first = Sections::new(&state, None, false, false).project(TEMPLATE);
    assert!(first.contains("completed_action_result_reused"));
    assert!(!first.contains("read_only_child_review_v1"));
    state
        .task_observations
        .push(serde_json::json!({"owner_layer":"subagent_runtime"}));
    assert!(Sections::new(&state, None, false, false)
        .project(TEMPLATE)
        .contains("read_only_child_review_v1"));
}

#[test]
fn new_round_defers_only_post_observation_details_and_retains_evidence_rules() {
    let template = include_str!("../../../../../prompts/layers/overlays/native_action_protocol.md");
    let mut sections = Sections {
        observations: false,
        child_contract: false,
        materialized: false,
        handoff: false,
        delegated: false,
    };
    let first = sections.project(template);
    assert!(first.contains("obtain the evidence first"));
    assert!(first.contains("Listings prove names/metadata"));
    assert!(first.contains("Never invent completion"));
    assert!(first.contains("Never assert an unstated sequence"));
    assert!(first.contains("declared parameter names and types"));
    assert!(first.contains("__SKILL_PLAYBOOKS__"));
    assert!(!first.contains("exact provenance.step_id"));
    for (observations, child, handoff, delegated) in [
        (true, false, false, false),
        (false, true, false, false),
        (false, false, true, false),
        (false, false, false, true),
    ] {
        sections.observations = observations;
        sections.child_contract = child;
        sections.handoff = handoff;
        sections.delegated = delegated;
        let active = sections.project(template);
        assert!(active.contains("exact provenance.step_id"));
        assert!(active.contains("task_plan_reconciliation_required"));
    }
}

#[test]
fn measure_identical_goal_projection() {
    let request = "sample input 交付内容と条件。".repeat(256);
    let reference = project_goal(TEMPLATE, &request, &request);
    let render = |goal: &str| {
        crate::render_prompt_template(
            TEMPLATE,
            &[("__USER_REQUEST__", &request), ("__GOAL__", goal)],
        )
    };
    let before = render(&request);
    let after = render(reference);
    assert_eq!(after.matches(&request).count(), 1);
    assert_eq!(before.matches(&request).count(), 2);
    let changed = format!("{request}!");
    assert_eq!(project_goal(TEMPLATE, &request, &changed), changed);
    assert_eq!(project_goal("__GOAL__", &request, &request), request);
    let tokens = |text: &str| crate::token_estimator::estimate_generic_tokens(text).provider_tokens;
    assert!(tokens(&after) < tokens(&before));
    println!(
        "TOKEN_SAMPLE {}",
        serde_json::json!({"before":tokens(&before),"after":tokens(&after),"saved_bytes":before.len()-after.len()})
    );
}

#[test]
fn text_planners_preserve_exactly_one_copy_of_a_repeated_large_request() {
    for template in [
        include_str!("../../../../../prompts/layers/overlays/single_plan_execution_prompt.md"),
        include_str!("../../../../../prompts/layers/overlays/loop_incremental_plan_prompt.md"),
    ] {
        let request = "输入__TOOL_SPEC__".repeat(384);
        let projected = project_goal(template, &request, &request);
        let prompt = crate::render_prompt_template(
            template,
            &[("__USER_REQUEST__", &request), ("__GOAL__", projected), ("__TOOL_SPEC__", "tools")],
        );
        assert_eq!(prompt.matches(&request).count(), 1);
        assert!(projected.len() < 64);
        let changed = format!("{request}!");
        assert_eq!(project_goal(template, &request, &changed), changed);
        assert_eq!(project_goal(template, "short", "short"), "short");
    }
}
