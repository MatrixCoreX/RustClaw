use super::*;
fn task(tokens: u64) -> ClaimedTask {
    ClaimedTask { claim_attempt:1, task_id:uuid::Uuid::new_v4().to_string(), user_id:1,chat_id:1,user_key:None,channel:"ui".into(),external_user_id:None,external_chat_id:None,kind:"ask".into(),payload_json:json!({"task_role":"subagent_child","child_task_contract":{"budget":{"max_tokens":tokens}}}).to_string() }
}
#[test]
fn small_total_budget_is_rejected_before_call_or_provider_attempt() {
    let state = AppState::test_default_with_fixture_provider();
    let task = task(4096);
    let mut hints = ChatRequestHints::default();
    assert!(prepare(&state, &task, "prompt", "plan", &mut hints).is_err());
    assert_eq!(state.task_llm_call_count(&task.task_id), 0);
    let db = state.core.db.get().unwrap();
    let rows: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM task_model_token_reservations",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rows, 0);
}
#[test]
fn retries_finalizers_and_restart_share_the_frozen_ceiling_and_unknown_usage() {
    let state = AppState::test_default_with_fixture_provider();
    let task = task(19000);
    let mut hints = ChatRequestHints::default();
    let guard = prepare(&state, &task, "prompt", "plan", &mut hints).unwrap();
    let attempt = guard.start(&mut hints, "fixture", "model").unwrap();
    assert!(hints.max_tokens.unwrap() <= 8192);
    drop(attempt);
    // A cancelled or unknown first attempt remains reserved after constructing a new logical call.
    assert!(prepare(
        &state,
        &task,
        "prompt",
        "verifier",
        &mut ChatRequestHints::default()
    )
    .is_err());
}

#[test]
fn known_usage_is_settled_exactly_and_a_later_call_cannot_raise_the_frozen_ceiling() {
    let state = AppState::test_default_with_fixture_provider();
    let task = task(19000);
    let mut hints = ChatRequestHints::default();
    let guard = prepare(&state, &task, "prompt", "plan", &mut hints).unwrap();
    let attempt = guard.start(&mut hints, "fixture", "model").unwrap();
    attempt.finish(
        Some(&LlmUsageSnapshot {
            input_tokens: Some(1000),
            output_tokens: Some(500),
            ..Default::default()
        }),
        None,
        0,
        200,
    );
    assert_eq!(
        charged_tokens(&state.core.db.get().unwrap(), &task.task_id).unwrap(),
        Some(1500)
    );
    let attempt = guard.start(&mut hints, "fixture", "model").unwrap();
    drop(attempt);
    let mut raised = task.clone();
    raised.payload_json =
        json!({"child_task_contract":{"budget":{"max_tokens":999999}}}).to_string();
    assert!(prepare(
        &state,
        &raised,
        "prompt",
        "verifier",
        &mut ChatRequestHints::default()
    )
    .is_err());
}

#[test]
fn parent_calls_respect_persisted_child_reservations() {
    use crate::task_budget_contract::{
        BudgetAllocationKind, BudgetHardCeilings, BudgetUnits, TaskBudgetProfile, TaskBudgetSlice,
    };
    let state = AppState::test_default_with_fixture_provider().with_seeded_db_schema();
    let task = task(100000);
    state.seed_ask_task_row(&task.task_id, 1, 1, &task.payload_json);
    let mut slice = TaskBudgetSlice::new(
        TaskBudgetProfile::General,
        30000,
        BudgetHardCeilings {
            total_tokens: 100000,
            ..Default::default()
        },
    );
    slice
        .allocate(
            "child:1",
            "child:1",
            BudgetAllocationKind::ChildTask,
            BudgetUnits {
                tokens: 95000,
                ..Default::default()
            },
        )
        .unwrap();
    state.core.db.get().unwrap().execute("UPDATE tasks SET result_json=?2 WHERE task_id=?1",params![task.task_id,json!({"task_checkpoint":{"boundary_context":{"task_budget_slice":slice.to_machine_json()}}}).to_string()]).unwrap();
    assert!(prepare(
        &state,
        &task,
        "prompt",
        "plan",
        &mut ChatRequestHints::default()
    )
    .is_err());
}

#[test]
fn budget_usage_counts_protocol_aliases_cache_inputs_and_reported_total_without_double_counting() {
    let openai = LlmUsageSnapshot {
        prompt_tokens: Some(1000),
        completion_tokens: Some(200),
        total_tokens: Some(1200),
        reasoning_tokens: Some(50),
        cached_tokens: Some(800),
        ..Default::default()
    };
    assert_eq!(usage_charge(&openai), Some(1200));
    let anthropic = LlmUsageSnapshot {
        input_tokens: Some(100),
        output_tokens: Some(200),
        total_tokens: Some(300),
        cache_read_input_tokens: Some(800),
        cache_creation_input_tokens: Some(100),
        ..Default::default()
    };
    assert_eq!(usage_charge(&anthropic), Some(1200));
    let gemini=crate::providers::gemini_usage_snapshot(&json!({"usageMetadata":{"promptTokenCount":1000,"candidatesTokenCount":200,"thoughtsTokenCount":50,"toolUsePromptTokenCount":10,"cachedContentTokenCount":800}})).unwrap();
    assert_eq!(usage_charge(&gemini), Some(1260));
    assert_eq!(usage_charge(&LlmUsageSnapshot::default()), None);
}

#[test]
fn direct_verification_hint_is_stage_scoped_and_preserves_explicit_reasoning_preferences() {
    let state = AppState::test_default_with_fixture_provider();
    for (label, explicit, direct, effort, cap) in [
        ("verifier", None, true, Some("low"), 4096),
        ("transcript_review", None, true, Some("low"), 8192),
        ("plan", None, false, None, 8192),
        ("verifier", Some("high"), false, Some("high"), 4096),
    ] {
        let mut hints = ChatRequestHints {
            reasoning_effort: explicit.map(str::to_owned),
            ..Default::default()
        };
        prepare(&state, &task(100000), "fixture", label, &mut hints).unwrap();
        assert_eq!(hints.structured_verification, direct);
        assert_eq!(hints.reasoning_effort.as_deref(), effort);
        assert_eq!(hints.max_tokens, Some(cap));
    }
}

#[test]
fn recovery_minimum_is_funded_before_call_and_cannot_be_silently_clamped() {
    let state = AppState::test_default_with_fixture_provider();
    let task = task(20000);
    let mut hints = ChatRequestHints {
        max_tokens: Some(16384),
        minimum_output_tokens: Some(16384),
        ..Default::default()
    };
    let error = prepare(&state, &task, "prompt", "plan", &mut hints).unwrap_err();
    let detail: serde_json::Value = serde_json::from_str(&error).unwrap();
    assert_eq!(detail["provider_called"], false);
    assert_eq!(detail["minimum_output_tokens"], 16384);
    assert_eq!(state.task_llm_call_count(&task.task_id), 0);
}

#[test]
fn existing_explicit_small_caps_and_funded_recovery_keep_their_exact_limits() {
    for (cap, minimum) in [(64, None), (16384, Some(16384))] {
        let state = AppState::test_default_with_fixture_provider();
        let mut hints = ChatRequestHints {
            max_tokens: Some(cap),
            minimum_output_tokens: minimum,
            ..Default::default()
        };
        let guard = prepare(&state, &task(100000), "prompt", "plan", &mut hints).unwrap();
        let attempt = guard.start(&mut hints, "fixture", "model").unwrap();
        assert_eq!(hints.max_tokens, Some(cap));
        drop(attempt);
    }
}

#[test]
fn minimum_cannot_exceed_requested_generation_cap() {
    let state = AppState::test_default_with_fixture_provider();
    let mut hints = ChatRequestHints {
        max_tokens: Some(8192),
        minimum_output_tokens: Some(16384),
        ..Default::default()
    };
    let error = prepare(&state, &task(100000), "prompt", "plan", &mut hints).unwrap_err();
    let detail: serde_json::Value = serde_json::from_str(&error).unwrap();
    assert_eq!(detail["error_code"], "model_output_policy_limit");
    assert_eq!(detail["configured_output_tokens"], 8192);
    assert_eq!(detail["provider_called"], false);
}

#[test]
fn strict_recovery_floor_is_rechecked_after_concurrent_budget_reservation() {
    let state = AppState::test_default_with_fixture_provider();
    let task = task(100000);
    let mut hints = ChatRequestHints {
        max_tokens: Some(16384),
        minimum_output_tokens: Some(16384),
        ..Default::default()
    };
    let guard = prepare(&state, &task, "prompt", "plan", &mut hints).unwrap();
    state.core.db.get().unwrap().execute("INSERT INTO task_model_token_reservations(attempt_id,task_id,reserved_tokens,status) VALUES('other-attempt',?1,80000,'in_flight')",[&task.task_id]).unwrap();
    assert!(guard.start(&mut hints, "fixture", "model").is_err());
    assert_eq!(guard.attempts_started(), 0);
}
