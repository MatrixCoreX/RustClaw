use super::*;

fn restore(mut row: Value, last: &str) -> Value {
    let reference = row
        .as_object_mut()
        .unwrap()
        .remove("observed_output_reference")
        .unwrap();
    assert_eq!(reference["scope"], "value_excerpt_only");
    let value = match reference["projection"].as_str().unwrap() {
        "identity" => last.trim().to_string(),
        "agent_trace_v1" => crate::truncate_for_agent_trace(last.trim()),
        _ => panic!("unknown projection"),
    };
    assert_eq!(reference["excerpt_chars"], value.chars().count());
    assert_eq!(
        reference["excerpt_sha256"],
        format!("sha256:{:x}", Sha256::digest(value.as_bytes()))
    );
    row["observed_output"] = json!(value);
    row
}

#[test]
fn full_and_bounded_views_restore_exact_trace_bytes_and_keep_execution_metadata() {
    for last in ["α\tline\r\n".repeat(100), "α\tline\r\n".repeat(4000)] {
        let excerpt = crate::truncate_for_agent_trace(last.trim());
        let row = json!({"attempt_id":"a7","action_ref":"fixture.read","status":"ok",
            "args_fingerprint":"opaque-hash","retryable":false,"missing_evidence":[],"observed_output":excerpt});
        let input = json!([row.clone()]);
        let before = input.clone();
        let projected: Value = serde_json::from_str(&project(&input.to_string(), &last)).unwrap();
        assert_eq!(restore(projected[0].clone(), &last), row);
        assert_eq!(input, before);
    }
}

#[test]
fn partial_ledger_keeps_counts_origin_and_older_distinct_observations() {
    let last = "x".repeat(8000);
    let prior = json!({"attempt_id":"a1","observed_output":"y".repeat(1000)});
    let latest =
        json!({"attempt_id":"a11","observed_output":crate::truncate_for_agent_trace(&last)});
    let input = json!({"complete":false,"original_count":11,"returned_count":2,
        "canonical_location":"task_checkpoint.attempt_ledger","recent_attempts":[prior,latest]});
    let mut projected: Value = serde_json::from_str(&project(&input.to_string(), &last)).unwrap();
    let restored = restore(projected["recent_attempts"][1].clone(), &last);
    projected["recent_attempts"][1] = restored;
    assert_eq!(projected, input);
}

#[test]
fn distinct_values_small_payloads_collisions_and_unknown_shapes_stay_verbatim() {
    let last = "x".repeat(1000);
    for input in [
        "(empty)".to_string(),
        json!({}).to_string(),
        json!([]).to_string(),
        json!([{"observed_output":"different".repeat(200)}]).to_string(),
        json!([{"observed_output":"small"}]).to_string(),
        json!([{"observed_output":last,"observed_output_reference":"existing-data"}]).to_string(),
    ] {
        assert_eq!(project(&input, &last), input);
    }
}

#[test]
fn a_trace_reference_does_not_assert_unrecorded_tail_or_merge_two_operations() {
    let last = "x".repeat(12000);
    let excerpt = crate::truncate_for_agent_trace(last.trim());
    let input = json!([{"attempt_id":"a1","observed_output":excerpt},{"attempt_id":"a2","observed_output":excerpt}]);
    let value: Value = serde_json::from_str(&project(&input.to_string(), &last)).unwrap();
    assert_eq!(value.as_array().unwrap().len(), 2);
    assert_eq!(value[0], input[0]);
    assert_eq!(
        value[1]["observed_output_reference"]["projection"],
        "agent_trace_v1"
    );
    assert_eq!(restore(value[1].clone(), &last), input[1]);
}

#[test]
fn repair_reuses_only_an_identical_bound_tool_schema_and_preserves_other_evidence() {
    use super::super::{native_planner_request, ModelMessage, ModelRole};
    let mut request = native_planner_request(
        "protocol",
        "turn",
        Some(90),
        &[],
        &Default::default(),
        &[],
        &[],
        &[],
    );
    let schema = json!({"type":"object","description":"x".repeat(900)});
    let tool = request.tools.first_mut().expect("response tool");
    tool.input_schema = schema.clone();
    let name = tool.name.clone();
    let signal = json!({"protocol_observation":{
        "tool_name":name, "error_code":"fixture_error",
        "argument_constraints":{"exact_call_schema":schema,"remaining":["field"]}
    }})
    .to_string();
    request
        .messages
        .push(ModelMessage::text(ModelRole::User, signal.as_str()));
    let mut mismatch = request.clone();
    mismatch.tools[0].input_schema = json!({"type":"string"});
    assert_eq!(
        compact_repair_schema(&mut mismatch, &signal).as_ref(),
        signal.as_str()
    );
    let compact = compact_repair_schema(&mut request, &signal);
    assert!(compact.len() + 256 < signal.len());
    let value: Value = serde_json::from_str(compact.as_ref()).unwrap();
    let fields = &value["protocol_observation"]["argument_constraints"];
    assert_eq!(fields["remaining"], json!(["field"]));
    assert_eq!(fields["exact_call_schema_ref"]["name"], name);
    assert!(fields.get("exact_call_schema").is_none());
    assert_eq!(request.tools[0].input_schema, schema);
    assert_eq!(
        request.messages.last().unwrap(),
        &ModelMessage::text(ModelRole::User, compact.as_ref())
    );
}

#[test]
fn measure_repeated_attempt_excerpts() {
    let output = "multilingual 测量 ".repeat(128);
    let rows: Vec<_> = (1..=6)
        .map(|i| {
            json!({
                "attempt_id":format!("a{i}"),"action_ref":"fixture.read",
                "args_fingerprint":"fp","observed_output":output,"status":"ok"
            })
        })
        .collect();
    let ledger = serde_json::to_string(&rows).unwrap();
    let view = project(&ledger, "different final result");
    let projected: Vec<Value> = serde_json::from_str(&view).unwrap();
    assert_eq!(projected.len(), rows.len());
    assert_eq!(projected[0], rows[0]);
    println!(
        "LEDGER_SAMPLE {}",
        json!({"canonical_bytes":ledger.len(),"view_bytes":view.len()})
    );
}

#[test]
fn repeated_excerpts_keep_one_literal_in_the_same_visible_window() {
    let text = "例子\n".repeat(400);
    let first = json!({"attempt_id":"a9","action_ref":"fixture.read","args_fingerprint":"p","observed_output":text});
    let mut second = first.clone();
    second["attempt_id"] = json!("a10");
    second["status"] = json!("error");
    let mut third = second.clone();
    third["attempt_id"] = json!("a11");
    let original = json!({"complete":false,"original_count":11,"returned_count":3,
        "canonical_sha256":"fixture","recent_attempts":[first,second,third]});
    let full = original.to_string();
    let compact = project(&full, "other");
    assert!(compact.len() < full.len());
    let mut restored: Value = serde_json::from_str(&compact).unwrap();
    for idx in [1, 2] {
        let row = &mut restored["recent_attempts"][idx];
        let reference = row
            .as_object_mut()
            .unwrap()
            .remove("observed_output_reference")
            .unwrap();
        assert_eq!(reference["source"], "ATTEMPT_LEDGER");
        assert_eq!(reference["source_index"], 0);
        assert_eq!(reference["projection"], "identity");
        assert_eq!(reference["excerpt_chars"], text.chars().count());
        assert_eq!(
            reference["excerpt_sha256"],
            format!("sha256:{:x}", Sha256::digest(text.as_bytes()))
        );
        row["observed_output"] = json!(text);
    }
    assert_eq!(restored, original);
}

#[test]
fn duplicate_projection_ignores_other_arguments_unknown_shapes_and_existing_links() {
    let text = "x".repeat(1200);
    let row = json!({"action_ref":"fixture.read","args_fingerprint":"p","observed_output":text});
    for other in [
        json!({"action_ref":"fixture.read","args_fingerprint":"q","observed_output":text}),
        json!({"action_ref":"fixture.write","args_fingerprint":"p","observed_output":text}),
        json!({"action_ref":"fixture.read","args_fingerprint":"p","observed_output":text,"observed_output_reference":{}}),
        json!({"observed_output":text}),
    ] {
        let before = json!([row, other]).to_string();
        assert_eq!(project(&before, "other"), before);
    }
    let input = json!([row, row, row]).to_string();
    let projected = project(&input, &text);
    let view: Value = serde_json::from_str(&projected).unwrap();
    assert_eq!(view[0], row);
    assert_eq!(view[1]["observed_output_reference"]["source_index"], 0);
    assert_eq!(
        view[2]["observed_output_reference"]["source"],
        "LAST_TOOL_OR_MODEL_OUTPUT"
    );
    assert_eq!(project(&projected, &text), projected);
}
