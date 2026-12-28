use std::collections::BTreeMap;

use claw_core::model_turn::{
    ModelMessage, ModelRole, ModelToolChoice, ModelToolDefinition, ModelTurnRequest,
};
use serde_json::json;

use super::*;

#[test]
fn preserves_authoritative_context_and_tool_catalog() {
    let policy = crate::task_context_builder::ContextWindowPolicy::new(
        "fixture-provider".to_string(),
        "fixture-model".to_string(),
        4_096,
        512,
        512,
        256,
        1_000,
        crate::task_context_builder::ContextTokenScope::Total,
    );
    let system = ModelMessage::text(ModelRole::System, "authoritative-system-instruction");
    let request = ModelTurnRequest {
        messages: vec![
            system.clone(),
            ModelMessage::text(ModelRole::User, "dynamic-history ".repeat(4_000)),
        ],
        tools: vec![ModelToolDefinition {
            name: "fixture.lookup".to_string(),
            description: "fixture tool".to_string(),
            input_schema: json!({"type":"object","properties":{"id":{"type":"string"}}}),
            strict: true,
        }],
        tool_choice: ModelToolChoice::Required,
        response_schema: Some(json!({"type":"object"})),
        stream: false,
        metadata: BTreeMap::new(),
    };

    let mut prompt = "original prompt".to_owned();
    let mut recovered = request.clone();
    let observation = apply_recovery_for_policy(&policy, &mut recovered, &mut prompt)
        .expect("long dynamic context has a smaller recovery request");

    assert_eq!(recovered.messages[0], system);
    assert_eq!(recovered.tools, request.tools);
    assert_eq!(recovered.tool_choice, request.tool_choice);
    assert_eq!(recovered.response_schema, request.response_schema);
    assert!(
        serde_json::to_string(&recovered).unwrap().len()
            < serde_json::to_string(&request).unwrap().len()
    );
    assert!(prompt.contains("context_recovery_gap"));
    assert_eq!(observation["retry_limit"], 1);
    assert_eq!(observation["system_context_preserved"], true);
    assert_eq!(observation["tool_catalog_preserved"], true);
    assert_eq!(observation["completed_side_effect_replay"], false);
    assert!(observation.get("original_prompt").is_none());

    let repair = super::super::native_contract_retry_request(
        &recovered,
        r#"{"protocol_observation":{"error_code":"native_plan_tool_unknown"}}"#,
    );
    assert_eq!(repair.messages.len(), recovered.messages.len() + 1);
    assert!(repair.messages.starts_with(&recovered.messages));
    assert_eq!(repair.metadata["context_length_recovery_attempt"], 1);
    assert_ne!(repair.messages[1], request.messages[1]);
}

#[test]
fn protected_tool_catalog_alone_cannot_trigger_an_identical_retry() {
    let policy = crate::task_context_builder::ContextWindowPolicy::new(
        "fixture-provider".to_string(),
        "fixture-model".to_string(),
        4_096,
        512,
        512,
        256,
        1_000,
        crate::task_context_builder::ContextTokenScope::Total,
    );
    let request = ModelTurnRequest {
        messages: vec![ModelMessage::text(ModelRole::User, "short")],
        tools: vec![ModelToolDefinition {
            name: "fixture.lookup".to_string(),
            description: "tool description ".repeat(4_000),
            input_schema: json!({"type":"object"}),
            strict: true,
        }],
        tool_choice: ModelToolChoice::Required,
        response_schema: None,
        stream: false,
        metadata: BTreeMap::new(),
    };
    let mut active = request.clone();
    let mut prompt = "short".to_owned();
    assert!(apply_recovery_for_policy(&policy, &mut active, &mut prompt).is_none());
    assert_eq!(prompt, "short");
    assert_eq!(active.messages, request.messages);
    assert_eq!(active.metadata, request.metadata);
    assert_eq!(active.tools, request.tools);
}

#[test]
fn compactor_is_noop_below_budget_and_data_only_above_it() {
    assert_eq!(compact_text_to_token_budget("short", 100), "short");
    let compacted = compact_text_to_token_budget(&"abcdef".repeat(2_000), 256);
    assert!(compacted.contains("data_only=\"true\""));
    assert!(compacted.contains("canonical_events_preserved=\"true\""));
    assert!(compacted.len() < 12_000);
}
