use serde_json::json;

use super::*;

fn checkpoint_for_stage(stage: AgentCheckpointStage) -> crate::task_lifecycle::TaskCheckpoint {
    let mut source = LoopState::new();
    source.last_output = Some("machine-observation".to_string());
    source.history_compact = vec!["step=1 status=ok".to_string()].into();
    source
        .task_observations
        .push(json!({"kind": "tool_result", "status_code": "ok"}));
    source.latest_validation_result = Some(json!({
        "status_code": "verified",
        "changed_files": ["src/lib.rs"]
    }));
    source.delivery_messages = vec!["completed-result".to_string()];
    source.last_user_visible_respond = Some("completed-result".to_string());
    source.last_publishable_synthesis_output = Some("synthesized-result".to_string());
    source.last_capability_synthesis_output = Some("capability-result".to_string());
    source.resource_wait_attempts = 4;
    source.output_contract = Some(crate::IntentOutputContract {
        response_shape: crate::OutputResponseShape::Strict,
        requires_content_evidence: true,
        selection: crate::OutputSelectionContract {
            structured_field_selector: Some("title,source,link".to_string()),
            ..Default::default()
        },
        ..Default::default()
    });
    source
        .executed_step_results
        .push(crate::executor::StepExecutionResult {
            step_id: "step_1".to_string(),
            skill: "office_workspace".to_string(),
            status: crate::executor::StepExecutionStatus::Ok,
            output: Some(
                json!({
                    "preview": true,
                    "writes_performed": false,
                    "normalized_operations": [{"op": "add_heading"}]
                })
                .to_string(),
            ),
            error: None,
            started_at: 10,
            finished_at: 11,
        });
    source
        .round_traces
        .push(crate::task_journal::TaskJournalRoundTrace {
            round_no: 2,
            goal: "edit the document".to_string(),
            plan_result: Some(crate::PlanResult {
                goal: "edit the document".to_string(),
                missing_slots: Vec::new(),
                needs_confirmation: false,
                output_contract: None,
                steps: vec![crate::PlanStep {
                    step_id: "step_1".to_string(),
                    action_type: "call_capability".to_string(),
                    skill: "office.edit".to_string(),
                    args: json!({"path": "src/lib.rs"}),
                    depends_on: Vec::new(),
                    why: "edit the requested document".to_string(),
                }],
                planner_notes: String::new(),
                plan_kind: crate::PlanKind::Single,
                raw_plan_text: json!({
                    "steps": [{
                        "type": "call_capability",
                        "capability": "office.edit",
                        "args": {"path": "src/lib.rs"}
                    }]
                })
                .to_string(),
            }),
            ..Default::default()
        });
    source.loaded_capability_skills.insert("crypto".to_string());
    source.task_observations.push(json!({
        "observation_kind": "capability_resolution",
        "outcome": "resolved",
        "requested_capability": "office.edit",
        "resolved_capability": "office.edit",
        "resolved_tool_or_skill": "skill:office_workspace",
        "round_no": 2,
        "global_step": 1,
        "step_in_round": 1
    }));
    source
        .loaded_mcp_capabilities
        .insert("mcp.fixture.lookup".to_string());
    source.active_capability_scopes = vec![
        "registry.crypto".to_string(),
        "mcp_capability.mcp.fixture.lookup".to_string(),
    ];

    crate::task_lifecycle::TaskCheckpoint {
        schema_version: 1,
        checkpoint_id: format!("checkpoint-{}", stage.as_str()),
        boundary_context: json!({
            "schema_version": 1,
            "source": "stage_restart_matrix",
            "agent_loop_resume_state": build_checkpoint_resume_state(&source, stage),
        }),
        last_successful_round: Some(2),
        last_successful_step: Some("step_1".to_string()),
        pending_action: None,
        observations: vec![json!({"step_id": "step_1", "status": "ok"})],
        capability_results: Vec::new(),
        evidence_refs: vec!["step_1".to_string()],
        artifact_refs: vec!["changed_file:src/lib.rs".to_string()],
        completed_side_effect_refs: vec!["mutation:fingerprint".to_string()],
        budget: crate::task_lifecycle::CheckpointBudgetCounters {
            round: 2,
            step: 3,
            llm_calls: 2,
            tool_calls: 1,
            elapsed_ms: 400,
            llm_elapsed_ms: 250,
            tool_elapsed_ms: 150,
        },
        attempt_ledger: None,
        pending_async_job: None,
        repair_signal: None,
        resume_entrypoint: crate::task_lifecycle::ResumeEntrypoint::NextPlannerRound,
    }
}

#[test]
fn restart_matrix_restores_all_agent_phase_machine_state() {
    for stage in [
        AgentCheckpointStage::Planning,
        AgentCheckpointStage::ToolExecution,
        AgentCheckpointStage::Verification,
        AgentCheckpointStage::PatchReview,
        AgentCheckpointStage::FinalSynthesis,
    ] {
        let checkpoint = checkpoint_for_stage(stage);
        let mut restored = LoopState::new();

        crate::agent_engine::seed_loop_state_from_task_checkpoint(&mut restored, &checkpoint);

        assert_eq!(
            restored
                .output_vars
                .get("agent_loop.resume_stage")
                .map(String::as_str),
            Some(stage.as_str())
        );
        assert_eq!(restored.last_output.as_deref(), Some("machine-observation"));
        assert!(restored
            .history_compact
            .iter()
            .any(|entry| entry == "step=1 status=ok"));
        assert!(restored.task_observations.iter().any(|item| {
            item.get("status_code").and_then(serde_json::Value::as_str) == Some("ok")
        }));
        assert!(restored.task_observations.iter().any(|item| {
            item.get("observation_kind")
                .and_then(serde_json::Value::as_str)
                == Some("checkpoint_step_provenance")
                && item
                    .get("requested_capability")
                    .and_then(serde_json::Value::as_str)
                    == Some("office.edit")
                && item
                    .get("resolved_tool_or_skill")
                    .and_then(serde_json::Value::as_str)
                    == Some("office_workspace")
        }));
        assert_eq!(
            restored
                .latest_validation_result
                .as_ref()
                .and_then(|value| value.get("status_code"))
                .and_then(serde_json::Value::as_str),
            Some("verified")
        );
        assert_eq!(
            restored.last_publishable_synthesis_output.as_deref(),
            Some("synthesized-result")
        );
        assert_eq!(
            restored.last_capability_synthesis_output.as_deref(),
            Some("capability-result")
        );
        assert_eq!(restored.resource_wait_attempts, 4);
        let output_contract = restored
            .output_contract
            .as_ref()
            .expect("checkpoint output contract");
        assert_eq!(
            output_contract.response_shape,
            crate::OutputResponseShape::Strict
        );
        assert!(output_contract.requires_content_evidence);
        assert_eq!(
            output_contract
                .selection
                .structured_field_selector
                .as_deref(),
            Some("title,source,link")
        );
        assert_eq!(restored.executed_step_results.len(), 1);
        assert_eq!(restored.executed_step_results[0].step_id, "step_1");
        assert_eq!(restored.executed_step_results[0].skill, "office_workspace");
        assert_eq!(
            restored.executed_step_results[0].status,
            crate::executor::StepExecutionStatus::Ok
        );
        assert!(restored.executed_step_results[0]
            .output
            .as_deref()
            .is_some_and(|output| output.contains("writes_performed")));
        assert_eq!(
            restored.loaded_capability_skills,
            std::collections::BTreeSet::from(["crypto".to_string()])
        );
        assert_eq!(
            restored.loaded_mcp_capabilities,
            std::collections::BTreeSet::from(["mcp.fixture.lookup".to_string()])
        );
        assert_eq!(
            restored.active_capability_scopes,
            vec![
                "registry.crypto".to_string(),
                "mcp_capability.mcp.fixture.lookup".to_string(),
            ]
        );
        assert_eq!(
            restored
                .successful_action_fingerprints
                .get("mutation:fingerprint"),
            Some(&1)
        );
    }
}

#[test]
fn invalid_checkpoint_output_contract_does_not_replace_existing_contract() {
    let boundary = json!({
        "agent_loop_resume_state": {
            "schema_version": 1,
            "stage": "planning",
            "output_contract": {
                "response_shape": "unsupported-shape"
            }
        }
    });
    let mut restored = LoopState::new();
    restored.output_contract = Some(crate::IntentOutputContract {
        response_shape: crate::OutputResponseShape::Scalar,
        ..Default::default()
    });

    let stage = restore_checkpoint_resume_state(&mut restored, &boundary);

    assert_eq!(stage, AgentCheckpointStage::Planning);
    assert_eq!(
        restored
            .output_contract
            .as_ref()
            .map(|contract| contract.response_shape),
        Some(crate::OutputResponseShape::Scalar)
    );
}

#[test]
fn restart_snapshot_preserves_large_state_and_ignores_unknown_stage_tokens() {
    let mut source = LoopState::new();
    source.last_output = Some("x".repeat(32_000));
    source
        .task_observations
        .push(json!({"payload": "x".repeat(32_000)}));
    let mut snapshot = build_checkpoint_resume_state(&source, AgentCheckpointStage::ToolExecution);
    snapshot["stage"] = json!("untrusted_stage");
    snapshot["loaded_capability_skills"] = json!([
        "crypto",
        "weather",
        "bad group",
        "rss_fetch",
        "kb",
        "extra_group"
    ]);
    let boundary = json!({"agent_loop_resume_state": snapshot});
    let mut restored = LoopState::new();

    let stage = restore_checkpoint_resume_state(&mut restored, &boundary);

    assert_eq!(stage, AgentCheckpointStage::Planning);
    assert_eq!(restored.last_output.as_deref().map(str::len), Some(32_000));
    assert_eq!(
        restored.task_observations[0]["payload"]
            .as_str()
            .map(str::len),
        Some(32_000)
    );
    assert_eq!(
        restored.loaded_capability_skills,
        std::collections::BTreeSet::from([
            "crypto".to_string(),
            "extra_group".to_string(),
            "kb".to_string(),
            "rss_fetch".to_string(),
            "weather".to_string(),
        ])
    );
}

#[test]
fn checkpoint_resume_state_keeps_recent_recovery_records_bounded() {
    let mut source = LoopState::new();
    for index in 0..160 {
        source.history_compact.push(format!("history-{index}"));
        source.task_observations.push(json!({"sequence": index}));
        source
            .executed_step_results
            .push(crate::executor::StepExecutionResult {
                step_id: format!("step-{index}"),
                skill: "fs_basic".to_string(),
                status: crate::executor::StepExecutionStatus::Ok,
                output: Some(format!("output-{index}")),
                error: None,
                started_at: index,
                finished_at: index + 1,
            });
    }

    let snapshot = build_checkpoint_resume_state(&source, AgentCheckpointStage::ToolExecution);

    assert_eq!(snapshot["history_compact"].as_array().unwrap().len(), 128);
    assert_eq!(snapshot["history_compact"][0], json!("history-32"));
    assert_eq!(snapshot["task_observations"].as_array().unwrap().len(), 128);
    assert_eq!(snapshot["task_observations"][0]["sequence"], json!(32));
    assert_eq!(
        snapshot["executed_step_results"].as_array().unwrap().len(),
        128
    );
    assert_eq!(
        snapshot["executed_step_results"][0]["step_id"],
        json!("step-32")
    );
}

#[test]
fn refresh_skips_unbound_snapshots_and_keeps_the_latest_window_on_resume() {
    let mut runtime = LoopState::new();
    for index in 0..(CHECKPOINT_RECENT_HISTORY_LIMIT + 3) {
        runtime.history_compact.push(format!("entry-{index}"));
        runtime.task_observations.push(json!({"index": index}));
    }
    for bad in [None, Some(json!({})), Some(json!({"boundary_context": []}))] {
        runtime.task_checkpoint = bad.clone();
        crate::agent_engine::support::refresh_agent_loop_checkpoint_snapshot(&mut runtime);
        assert_eq!(runtime.task_checkpoint, bad);
    }
    let initial = json!({"boundary_context":{"existing":true},"checkpoint_id":"same"});
    runtime.task_checkpoint = Some(initial);
    crate::agent_engine::support::refresh_agent_loop_checkpoint_snapshot(&mut runtime);
    let first = runtime.task_checkpoint.clone().unwrap();
    assert_eq!(first["checkpoint_id"], "same");
    assert_eq!(first["boundary_context"]["existing"], true);
    assert_eq!(
        first["boundary_context"]["agent_loop_resume_state"]["history_compact"][0],
        "entry-3"
    );
    assert_eq!(first["attempt_ledger"], Value::Null);
    let mut restored = LoopState::new();
    restore_checkpoint_resume_state(&mut restored, &first["boundary_context"]);
    assert_eq!(
        restored.history_compact.len(),
        CHECKPOINT_RECENT_HISTORY_LIMIT
    );
    assert_eq!(
        restored.history_compact.last(),
        runtime.history_compact.last()
    );
    assert_eq!(
        restored.task_observations.last(),
        runtime.task_observations.last()
    );
    crate::agent_engine::support::refresh_agent_loop_checkpoint_snapshot(&mut runtime);
    assert_eq!(runtime.task_checkpoint.as_ref(), Some(&first));
}
