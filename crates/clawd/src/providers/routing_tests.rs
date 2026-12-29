use std::sync::Arc;

use claw_core::config::{LlmModelPricingConfig, LlmProviderConfig, LlmProviderParams};
use tokio::sync::Semaphore;

use super::*;

fn provider(
    name: &str,
    priority: i32,
    context_window_tokens: Option<usize>,
    modalities: &[&str],
    supports_tools: bool,
    expected_latency_ms: u64,
    combined_price_per_million: Option<f64>,
) -> Arc<LlmProviderRuntime> {
    Arc::new(LlmProviderRuntime {
        config: LlmProviderConfig {
            name: name.to_string(),
            provider_type: "openai_compat".to_string(),
            base_url: "https://example.invalid/v1".to_string(),
            api_key: "test".to_string(),
            model: format!("{name}-model"),
            context_window_tokens,
            input_modalities: modalities.iter().map(|value| value.to_string()).collect(),
            supports_tools,
            expected_latency_ms: Some(expected_latency_ms),
            priority,
            timeout_seconds: 30,
            max_concurrency: 1,
            params: LlmProviderParams::default(),
        },
        pricing: combined_price_per_million.map(|price| LlmModelPricingConfig {
            provider: name.to_string(),
            model: format!("{name}-model"),
            effective_from: "2026-07-18".to_string(),
            currency: "USD".to_string(),
            source: None,
            input_usd_per_million: Some(price / 2.0),
            output_usd_per_million: Some(price / 2.0),
            cache_read_usd_per_million: None,
            cache_write_usd_per_million: None,
            reasoning_usd_per_million: None,
            long_context_threshold_tokens: None,
            long_context_input_usd_per_million: None,
            long_context_output_usd_per_million: None,
            long_context_cache_read_usd_per_million: None,
        }),
        latency: Arc::new(LlmProviderLatencyTracker::default()),
        client: reqwest::Client::new(),
        semaphore: Arc::new(Semaphore::new(1)),
        breaker: Arc::new(crate::providers::CircuitBreaker::new()),
    })
}

#[test]
fn routing_filters_incompatible_modality_context_and_tool_contracts() {
    let text_only = provider(
        "text-only",
        1,
        Some(1_000_000),
        &["text"],
        true,
        100,
        Some(1.0),
    );
    let short_context = provider(
        "short-context",
        2,
        Some(100),
        &["text", "image"],
        true,
        100,
        Some(1.0),
    );
    let no_tools = provider(
        "no-tools",
        3,
        Some(1_000_000),
        &["text", "image"],
        false,
        100,
        Some(1.0),
    );
    let eligible = provider(
        "eligible",
        4,
        Some(1_000_000),
        &["text", "image"],
        true,
        100,
        Some(1.0),
    );
    let hints = ChatRequestHints {
        required_input_modalities: vec!["image".to_string()],
        minimum_context_window_tokens: Some(10_000),
        requires_native_tools: true,
        ..Default::default()
    };

    let plan = route_providers(
        vec![text_only, short_context, no_tools, eligible],
        "routing prompt",
        &hints,
    );

    assert_eq!(plan.providers.len(), 1);
    assert_eq!(plan.providers[0].config.name, "eligible");
    let eligible_evaluation = plan
        .evaluations
        .iter()
        .find(|evaluation| evaluation.provider == "eligible")
        .expect("eligible provider evaluation");
    assert_eq!(eligible_evaluation.output_reserve_tokens, 4_096);
    assert_eq!(eligible_evaluation.request_timeout_seconds, 30);
    assert_eq!(eligible_evaluation.estimator_confidence, "conservative");
    assert!(plan.evaluations.iter().any(|evaluation| {
        evaluation.provider == "text-only"
            && evaluation
                .exclusion_codes
                .iter()
                .any(|code| code == "required_input_modality_unsupported")
    }));
    assert!(plan.evaluations.iter().any(|evaluation| {
        evaluation.provider == "short-context"
            && evaluation
                .exclusion_codes
                .iter()
                .any(|code| code == "context_window_insufficient")
    }));
    assert!(plan.evaluations.iter().any(|evaluation| {
        evaluation.provider == "no-tools"
            && evaluation
                .exclusion_codes
                .iter()
                .any(|code| code == "native_tools_required")
    }));
}

#[test]
fn low_cost_and_low_latency_preferences_use_machine_metadata() {
    let cheap_slow = provider(
        "cheap-slow",
        9,
        Some(1_000_000),
        &["text"],
        true,
        5_000,
        Some(0.5),
    );
    let costly_fast = provider(
        "costly-fast",
        1,
        Some(1_000_000),
        &["text"],
        true,
        100,
        Some(5.0),
    );

    let low_cost = route_providers(
        vec![costly_fast.clone(), cheap_slow.clone()],
        "routing prompt",
        &ChatRequestHints {
            routing_preference: LlmRoutingPreference::LowCost,
            ..Default::default()
        },
    );
    let low_latency = route_providers(
        vec![cheap_slow, costly_fast],
        "routing prompt",
        &ChatRequestHints {
            routing_preference: LlmRoutingPreference::LowLatency,
            ..Default::default()
        },
    );

    assert_eq!(low_cost.providers[0].config.name, "cheap-slow");
    assert_eq!(low_latency.providers[0].config.name, "costly-fast");
}

#[test]
fn routing_uses_observed_latency_and_places_open_breaker_last() {
    let observed_fast = provider(
        "observed-fast",
        2,
        Some(1_000_000),
        &["text"],
        true,
        9_000,
        Some(1.0),
    );
    observed_fast.latency.note_sample(50);
    let open_breaker = provider(
        "open-breaker",
        1,
        Some(1_000_000),
        &["text"],
        true,
        10,
        Some(0.1),
    );
    for _ in 0..3 {
        open_breaker.breaker.before_attempt().note_failure();
    }

    let plan = route_providers(
        vec![open_breaker, observed_fast],
        "routing prompt",
        &ChatRequestHints {
            routing_preference: LlmRoutingPreference::LowLatency,
            ..Default::default()
        },
    );

    assert_eq!(plan.providers[0].config.name, "observed-fast");
    let evaluation = plan
        .evaluations
        .iter()
        .find(|evaluation| evaluation.provider == "observed-fast")
        .expect("observed provider evaluation");
    assert_eq!(evaluation.latency_sample_count, 1);
    assert_eq!(evaluation.routing_latency_ms, 50);
}

#[test]
fn native_route_accounts_for_tool_schemas_and_only_retries_reducible_input() {
    use claw_core::model_turn::{
        ModelMessage, ModelRole, ModelToolChoice, ModelToolDefinition, ModelTurnRequest,
    };
    let narrow = provider("small", 1, Some(2048), &["text"], true, 10, Some(0.1));
    let large = provider("large", 2, Some(128_000), &["text"], true, 100, Some(1.0));
    let mut hints = ChatRequestHints {
        requires_native_tools: true,
        max_tokens: Some(256),
        ..Default::default()
    };
    let mut request = ModelTurnRequest {
        messages: vec![ModelMessage::text(ModelRole::User, "small turn")],
        tools: Vec::new(),
        tool_choice: ModelToolChoice::Auto,
        response_schema: None,
        stream: false,
        metadata: Default::default(),
    };
    let run = |providers, request: &ModelTurnRequest, hints: &ChatRequestHints| {
        route_providers(providers, &serde_json::to_string(request).unwrap(), hints)
    };
    let short = run(vec![narrow.clone(), large.clone()], &request, &hints);
    assert_eq!(short.providers[0].config.name, "small");
    request.tools.push(ModelToolDefinition {
        name: "fixture.read".into(),
        description: "schema ".repeat(4000),
        input_schema: serde_json::json!({"type":"object"}),
        strict: true,
    });
    let long = run(vec![narrow.clone(), large], &request, &hints);
    assert_eq!(long.providers.len(), 1);
    assert_eq!(long.providers[0].config.name, "large");
    assert!(!long.can_retry_shorter_input(&hints));
    let pinned = run(vec![narrow.clone()], &request, &hints);
    assert!(pinned.providers.is_empty());
    assert!(pinned.can_retry_shorter_input(&hints));
    hints.minimum_context_window_tokens = Some(4096);
    assert!(!run(vec![narrow.clone()], &request, &hints).can_retry_shorter_input(&hints));
    hints.minimum_context_window_tokens = None;
    hints.required_input_modalities = vec!["image".into()];
    assert!(!run(vec![narrow], &request, &hints).can_retry_shorter_input(&hints));
    assert!(!run(vec![], &request, &hints).can_retry_shorter_input(&hints));
}

#[cfg(feature = "read-batch-measurements")]
#[test]
fn measure_provider_routing_scans() {
    let prompt = "fixture lookup 文本 42 🦀 ".repeat(8192);
    for count in [1, 8] {
        let pool: Vec<_> = (0..count)
            .map(|n| {
                provider(
                    &format!("fixture-{n}"),
                    n,
                    Some(1_000_000),
                    &["text"],
                    true,
                    50,
                    Some(1.0),
                )
            })
            .collect();
        let mut durations = Vec::new();
        let mut scans = 0;
        for _ in 0..9 {
            crate::token_estimator::INPUT_SCANS.with(|value| value.set(0));
            let start = std::time::Instant::now();
            let route = route_providers(pool.clone(), &prompt, &ChatRequestHints::default());
            durations.push(start.elapsed().as_micros());
            scans = crate::token_estimator::INPUT_SCANS.with(|value| value.get());
            assert_eq!(scans, 1);
            assert_eq!(route.providers.len(), pool.len());
            assert!(route.evaluations.iter().all(|entry| {
                entry.prompt_byte_count == prompt.len() && entry.estimated_prompt_tokens > 0
            }));
        }
        durations.sort_unstable();
        println!(
            "ROUTE_SAMPLE {}",
            serde_json::json!({
                "providers": count, "input_bytes": prompt.len(), "scans": scans, "median_us": durations[4],
            })
        );
    }
}
