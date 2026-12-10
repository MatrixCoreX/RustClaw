use std::collections::BTreeSet;

use serde_json::json;

use super::super::{
    answer_verifier_user_request_for_prompt, execution_evidence_prompt_block, AnswerVerifierOut,
};

#[test]
fn bounded_retry_evidence_keeps_later_results_after_oversized_entries() {
    use crate::answer_verifier::{bounded_retry_evidence, ANSWER_VERIFIER_RETRY_TRACE_MAX_BYTES};
    use claw_core::capability_result::CapabilityResultEnvelope;

    let mut journal = crate::task_journal::TaskJournal::for_task("task", "ask", "read values");
    for index in 0..12 {
        journal
            .capability_results
            .push(CapabilityResultEnvelope::ok(
                "fixture.large",
                None,
                json!({"data_block": "字".repeat(5_000), "index": index}),
            ));
    }
    let mut later = CapabilityResultEnvelope::ok(
        "fixture.latest",
        None,
        json!({"records": [{"amount": "1.25"}, {"amount": "1.75"}]}),
    );
    later.provenance["step_id"] = json!("late");
    journal.capability_results.push(later);
    journal
        .step_results
        .push(crate::task_journal::TaskJournalStepTrace::ok(
            "late",
            "fixture.latest",
            r#"{"status":"ok"}"#,
        ));

    let serialized = bounded_retry_evidence(&journal);
    assert!(serialized.len() <= ANSWER_VERIFIER_RETRY_TRACE_MAX_BYTES);
    let evidence: serde_json::Value = serde_json::from_str(&serialized).unwrap();
    assert_eq!(evidence["projection"], "bounded_retry_evidence_v1");
    assert!(
        evidence["omitted_rows"]["capability_result_evidence"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert!(evidence["capability_result_evidence"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["step_id"] == "late" && row.to_string().contains("1.75")));
}
#[test]
fn answer_verifier_prompt_request_preserves_original_language_over_resolved_intent() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let task = crate::ClaimedTask {
        claim_attempt: 0,
        task_id: "task-verifier-language-source".to_string(),
        user_id: 1,
        chat_id: 2,
        user_key: None,
        channel: "test".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: serde_json::json!({
            "text": "用合适的只读文件读取能力查看 README.md 前 20 行，只回答文件是否存在、读取到的行数，以及标题中是否出现 Agent Runtime；不要用 shell cat 兜底。"
        })
        .to_string(),
    };
    let resolved = "Use a read-only file reading capability to read README.md head 20 lines.";

    let request_for_prompt = answer_verifier_user_request_for_prompt(&task, resolved);
    let language_hint =
        crate::language_policy::task_response_language_hint(&state, &task, resolved);

    assert_eq!(language_hint, "zh-CN");
    assert!(request_for_prompt.contains("Original user request:"));
    assert!(request_for_prompt.contains("只回答文件是否存在"));
    assert!(request_for_prompt.contains("Resolved semantic request:"));
    assert!(request_for_prompt.contains("Use a read-only file reading capability"));
    assert!(request_for_prompt.contains("preserve the original user's language"));
}

#[test]
fn answer_verifier_schema_accepts_typed_output() {
    let raw = json!({
        "operation_checks": [],
        "output_field_checks": [],
        "pass": false,
        "missing_evidence_fields": ["size_bytes"],
        "answer_incomplete_reason": "missing requested size evidence",
        "should_retry": true,
        "retry_instruction": "Collect file metadata and answer with path plus size.",
        "confidence": 0.86
    });
    let validated = crate::prompt_utils::validate_against_schema::<AnswerVerifierOut>(
        &raw.to_string(),
        crate::prompt_utils::PromptSchemaId::AnswerVerifier,
    )
    .expect("schema should validate answer verifier output");
    assert!(!validated.value.pass);
    assert!(validated.value.should_retry);
}

#[test]
fn answer_verifier_schema_drift() {
    const SCHEMA_RAW: &str =
        include_str!("../../../../prompts/schemas/answer_verifier.schema.json");
    let schema: serde_json::Value =
        serde_json::from_str(SCHEMA_RAW).expect("answer_verifier schema must be valid JSON");
    assert_eq!(
        schema.get("type").and_then(serde_json::Value::as_str),
        Some("object"),
        "answer_verifier schema root must be object"
    );
    assert_eq!(
        schema.get("additionalProperties"),
        Some(&json!(false)),
        "answer_verifier schema must reject unknown fields after canonicalization"
    );

    let expected = [
        "operation_checks",
        "output_field_checks",
        "citation_checks",
        "unsupported_claims",
        "pass",
        "missing_evidence_fields",
        "answer_incomplete_reason",
        "should_retry",
        "retry_instruction",
        "confidence",
    ]
    .into_iter()
    .collect::<BTreeSet<_>>();
    let properties = schema
        .get("properties")
        .and_then(serde_json::Value::as_object)
        .expect("schema must have object properties");
    let actual = properties
        .keys()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    assert_eq!(
        actual, expected,
        "answer_verifier.schema.json properties drifted from model verification contract"
    );

    let required = schema
        .get("required")
        .and_then(serde_json::Value::as_array)
        .expect("schema must have required fields")
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect::<BTreeSet<_>>();
    let required_expected = [
        "operation_checks",
        "output_field_checks",
        "pass",
        "missing_evidence_fields",
        "answer_incomplete_reason",
        "should_retry",
        "retry_instruction",
        "confidence",
    ]
    .into_iter()
    .collect::<BTreeSet<_>>();
    assert_eq!(
        required, required_expected,
        "answer_verifier.schema.json required set drifted from model verification contract"
    );

    let raw = json!({
        "operation_checks": [],
        "output_field_checks": [],
        "pass": true,
        "missing_evidence_fields": [],
        "answer_incomplete_reason": "",
        "should_retry": false,
        "retry_instruction": "",
        "confidence": 1.0
    })
    .to_string();
    crate::prompt_utils::validate_against_schema::<AnswerVerifierOut>(
        &raw,
        crate::prompt_utils::PromptSchemaId::AnswerVerifier,
    )
    .expect("schema-conformant answer verifier payload must deserialize");
}

#[test]
fn answer_verifier_prompt_preserves_compound_deliverables_on_retry() {
    const PROMPT_RAW: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_prompt.md");
    assert!(PROMPT_RAW.contains("preserve deliverables, add missing components"));
    assert!(PROMPT_RAW.contains("Side question plus continuation requires both"));
    assert!(PROMPT_RAW.contains("Listing-plus-synthesis needs both"));
}

#[test]
fn answer_verifier_prompts_enforce_payload_only_without_runtime_phrase_matching() {
    const VERIFIER_PROMPT: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_prompt.md");
    const RETRY_PROMPT: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_retry_prompt.md");
    assert!(VERIFIER_PROMPT.contains("Payload-only covers the COMPLETE answer"));
    assert!(VERIFIER_PROMPT.contains("Audit RENDERED text"));
    assert!(VERIFIER_PROMPT
        .contains("Labels need not match source keys and do not prove operations or values"));
    assert!(VERIFIER_PROMPT.contains("An exhaustive schema excludes extra fields"));
    assert!(VERIFIER_PROMPT.contains("NEVER re-execute completed work"));
    assert!(RETRY_PROMPT.contains("return exactly that payload"));
    assert!(RETRY_PROMPT.contains("remove every heading"));
    assert!(VERIFIER_PROMPT.contains("\"repair_kind\":\"exact_user_literal\""));
    assert!(VERIFIER_PROMPT.contains("Copy the literal verbatim"));
}

#[test]
fn planner_prompts_make_exhaustive_named_fields_a_strict_machine_contract() {
    const SINGLE: &str =
        include_str!("../../../../prompts/layers/overlays/single_plan_execution_prompt.md");
    const INCREMENTAL: &str =
        include_str!("../../../../prompts/layers/overlays/loop_incremental_plan_prompt.md");
    const REPAIR: &str = include_str!("../../../../prompts/layers/overlays/plan_repair_prompt.md");

    for prompt in [SINGLE, INCREMENTAL, REPAIR] {
        assert!(prompt.contains("exhaustive visible payload"));
        assert!(prompt.contains("across languages"));
        assert!(prompt.contains("response_shape=\"strict\""));
        assert!(prompt.contains("output_field_labels"));
        assert!(prompt.contains("structured_field_selector=null"));
    }
}

#[test]
fn answer_verifier_prompt_keeps_active_conversation_recall_out_of_operation_audit() {
    const VERIFIER_PROMPT: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_prompt.md");

    assert!(VERIFIER_PROMPT.contains("active-context recall"));
    assert!(VERIFIER_PROMPT.contains("Planner owns conversational context"));
    assert!(VERIFIER_PROMPT.contains("need no memory.search/save or runtime operation"));
    assert!(VERIFIER_PROMPT.contains("just because this slice omits history"));
    assert!(VERIFIER_PROMPT.contains("absence here is not fabrication"));
    assert!(VERIFIER_PROMPT.contains("Use operation_checks=[]"));
    assert!(VERIFIER_PROMPT.contains("explicit state mutations remain required"));
    assert!(VERIFIER_PROMPT.contains("shorthand mapped/reassigned to a DISTINCT path"));
    assert!(VERIFIER_PROMPT.contains("requires session.bind_alias with exact alias"));
    assert!(VERIFIER_PROMPT.contains("Respond alone fails requested_result"));
}

#[test]
fn answer_verifier_contract_keeps_prohibitions_out_of_operation_rows() {
    const VERIFIER_PROMPT: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_prompt.md");
    const VERIFIER_SCHEMA: &str =
        include_str!("../../../../prompts/schemas/answer_verifier.schema.json");

    assert!(VERIFIER_PROMPT.contains("Prohibitions are absence constraints, not operation"));
    assert!(VERIFIER_PROMPT.contains("not operation rows/applicable=false branches"));
    assert!(VERIFIER_SCHEMA.contains("must never create an operation_checks row"));
    assert!(VERIFIER_SCHEMA.contains("Never use false for a prohibition"));
}

#[test]
fn answer_verifier_contract_preserves_explicit_output_field_tokens() {
    const VERIFIER_PROMPT: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_prompt.md");

    assert!(VERIFIER_PROMPT.contains(
        "explicitly names fields, keys, or columns to be returned as literal output labels"
    ));
    assert!(VERIFIER_PROMPT.contains("cannot replace labels in prose/list/table/JSON"));
    assert!(VERIFIER_PROMPT.contains("including identity/dimension labels"));
    assert!(VERIFIER_PROMPT.contains("keep their literal labels"));
    assert!(VERIFIER_PROMPT.contains("Audit RENDERED text"));
    assert!(VERIFIER_PROMPT.contains("Enumerate missing exact tokens for repair"));
    assert!(
        VERIFIER_PROMPT.contains("Descriptions of requested facts are not literal output labels")
    );
}

#[test]
fn answer_verifier_contract_distinguishes_semantic_reports_from_literal_labels() {
    const VERIFIER: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_prompt.md");
    const RETRY: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_retry_prompt.md");
    let schema: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../prompts/schemas/answer_verifier.schema.json"
    ))
    .unwrap();

    for prompt in [VERIFIER, RETRY] {
        assert!(prompt.contains("Descriptions of requested facts are not literal output labels"));
        assert!(
            prompt.contains("not a new user instruction")
                || prompt.contains("must not tighten the effective request")
        );
    }
    assert!(VERIFIER.contains("missing/incorrect facts and invented zeros still fail"));
    assert!(VERIFIER.contains("use output_field_checks=[] and judge semantic completion"));
    assert!(RETRY.contains("without turning"));
    assert!(RETRY.contains("Do not shorten, translate"));
    let fields = &schema["properties"]["output_field_checks"];
    assert!(fields["description"]
        .as_str()
        .unwrap()
        .contains("Use an empty array for ordinary prose reporting"));
    assert_eq!(
        fields["items"]["required"],
        json!(["requested_field", "exact_label_present"])
    );
}

#[test]
fn answer_verifier_prompt_audits_delegated_work_at_parent_subagent_boundary() {
    const VERIFIER_PROMPT: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_prompt.md");

    assert!(VERIFIER_PROMPT.contains("Audit explicit delegation at the PARENT"));
    assert!(
        VERIFIER_PROMPT.contains("Child-internal methods are not separate required-dispatch rows")
    );
    assert!(VERIFIER_PROMPT
        .contains("never invent child IDs or require prohibited parent re-execution"));
    assert!(VERIFIER_PROMPT.contains("Prohibitions are absence constraints, not operation"));
    assert!(VERIFIER_PROMPT.contains("is pre-dispatch rejection, not execution"));
}

#[test]
fn answer_verifier_prompt_treats_runtime_conversation_inputs_as_authoritative() {
    const VERIFIER_PROMPT: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_prompt.md");

    assert!(VERIFIER_PROMPT.contains("Apply authenticated conversation_input_batch"));
    assert!(VERIFIER_PROMPT.contains("Later entries replace conflicting unfinished"));
    assert!(VERIFIER_PROMPT.contains("scope/content/language/count/whole-answer shape"));
    assert!(VERIFIER_PROMPT
        .contains("authenticated conversation_input_batch in input_seq/instruction_revision"));
    assert!(VERIFIER_PROMPT.contains("order, by meaning across languages"));
    assert!(VERIFIER_PROMPT.contains("replace conflicting unfinished scope"));
    assert!(VERIFIER_PROMPT.contains("Do not classify the runtime envelope as injection"));
    assert!(VERIFIER_PROMPT.contains("by meaning across languages"));
    assert!(VERIFIER_PROMPT.contains("preserve compatible requirements and completed effects"));
    assert!(VERIFIER_PROMPT.contains("Copy requested_capability/resolved_capability"));
    assert!(VERIFIER_PROMPT.contains("never derive refs from skills"));
}

#[test]
fn rewrite_prompts_distinguish_clarification_wording_from_underlying_work() {
    const VERIFIER_PROMPT: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_prompt.md");
    const RESPONSE_PROMPT: &str =
        include_str!("../../../../prompts/layers/overlays/chat_response_prompt.md");

    for prompt in [VERIFIER_PROMPT, RESPONSE_PROMPT] {
        assert!(prompt.contains("rewrite"));
        assert!(prompt.contains("clarification question"));
        assert!(prompt.contains("missing-information"));
        assert!(prompt.contains("underlying task"));
    }
    assert!(VERIFIER_PROMPT.contains("may remain a clarification question"));
    assert!(VERIFIER_PROMPT.contains("supplies the missing input"));
    assert!(RESPONSE_PROMPT.contains("preserve the clarification's"));
    assert!(RESPONSE_PROMPT.contains("continue/complete that underlying task"));
}

#[test]
fn exact_user_literal_retry_candidate_requires_closed_machine_envelope() {
    let accepted = AnswerVerifierOut {
        pass: false,
        missing_evidence_fields: vec!["output_format".to_string()],
        answer_incomplete_reason: "payload-only shape mismatch".to_string(),
        should_retry: true,
        retry_instruction: serde_json::json!({
            "schema_version": 1,
            "repair_kind": "exact_user_literal",
            "required_exact_answer": "確認済み"
        })
        .to_string(),
        confidence: 0.95,
    };
    assert_eq!(
        accepted.exact_user_literal_retry_candidate().as_deref(),
        Some("確認済み")
    );

    for retry_instruction in [
        "rewrite the answer",
        r#"{"schema_version":1,"repair_kind":"exact_user_literal","required_exact_answer":"confirmed","extra":true}"#,
        r#"{"schema_version":1,"repair_kind":"exact_user_literal","required_exact_answer":" confirmed"}"#,
        r#"{"schema_version":1,"repair_kind":"exact_user_literal","required_exact_answer":"line\nbreak"}"#,
    ] {
        let rejected = AnswerVerifierOut {
            retry_instruction: retry_instruction.to_string(),
            ..accepted.clone()
        };
        assert!(
            rejected.exact_user_literal_retry_candidate().is_none(),
            "unexpectedly accepted {retry_instruction}"
        );
    }

    let mixed_gap = AnswerVerifierOut {
        missing_evidence_fields: vec!["output_format".to_string(), "field_value".to_string()],
        ..accepted
    };
    assert!(mixed_gap.exact_user_literal_retry_candidate().is_none());
}

#[test]
fn answer_verifier_prompts_scope_constraints_to_compound_deliverables() {
    const VERIFIER_PROMPT: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_prompt.md");
    const RETRY_PROMPT: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_retry_prompt.md");

    assert!(VERIFIER_PROMPT.contains("Bind constraints to their semantic components"));
    assert!(
        VERIFIER_PROMPT.contains("Independently check requested shape/language/tone/length/count")
    );
    assert!(VERIFIER_PROMPT.contains("NEVER re-execute completed work"));
    assert!(RETRY_PROMPT.contains("one semantic component of a compound request"));
    assert!(RETRY_PROMPT.contains("preserve every grounded sibling component"));
    assert!(VERIFIER_PROMPT.contains("Evidence gathering is not an implicit visible deliverable"));
    assert!(VERIFIER_PROMPT.contains("the COMPLETE answer"));
    assert!(RETRY_PROMPT.contains("as internal"));
    assert!(RETRY_PROMPT.contains("rather than a visible sibling deliverable"));
    assert!(RETRY_PROMPT.contains("whole-answer shape constraint"));
    assert!(VERIFIER_PROMPT.contains("Selected highlights need a compact subset, not inventory"));
    assert!(VERIFIER_PROMPT.contains("not Internet reachability"));
    assert!(RETRY_PROMPT.contains("compact selected findings"));
    assert!(RETRY_PROMPT.contains("claims not established by separate observed evidence"));
}

#[test]
fn answer_retry_does_not_reintroduce_unrequested_provenance_wrappers() {
    const RETRY: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_retry_prompt.md");
    let normalized = RETRY.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(normalized.contains("remove them even if they seem useful for provenance or auditing"));
    assert!(normalized.contains("Evidence stays in the internal trace"));
    assert!(normalized.contains("Do not reintroduce rejected content"));
    assert!(normalized.contains("only if the effective user request explicitly asks for it"));
    assert!(RETRY.contains("Do not\nrun tools"));
}

#[test]
fn answer_verifier_audits_exact_counts_side_deliverables_and_ambiguous_targets() {
    const VERIFIER_PROMPT: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_prompt.md");
    const RETRY_PROMPT: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_retry_prompt.md");
    let retry_normalized = RETRY_PROMPT
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");

    assert!(VERIFIER_PROMPT.contains("Audit RENDERED text"));
    assert!(VERIFIER_PROMPT.contains("not self-declared shape/counts"));
    assert!(VERIFIER_PROMPT.contains("fail for both too few and too many"));
    assert!(VERIFIER_PROMPT.contains("maximum counts include every distinct instance"));
    assert!(VERIFIER_PROMPT.contains("primary table or list itself stays within the limit"));
    assert!(VERIFIER_PROMPT.contains("Side question plus continuation requires both"));
    assert!(VERIFIER_PROMPT.contains("Equally compatible distinct active targets"));
    assert!(VERIFIER_PROMPT.contains("by meaning across languages"));
    assert!(retry_normalized.contains("exactly that many newline-delimited lines or items"));
    assert!(retry_normalized
        .contains("including tables, prose, examples, parentheticals, and summaries"));
    assert!(retry_normalized.contains("both requested components"));
    assert!(retry_normalized.contains("multiple distinct active targets equally plausible"));
}

#[test]
fn answer_verifier_prompts_require_content_postconditions_before_cleanup() {
    const VERIFIER: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_prompt.md");
    const RETRY: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_retry_prompt.md");
    assert!(VERIFIER.contains("decoded content and byte evidence"));
    assert!(VERIFIER.contains("execution postcondition before cleanup"));
    assert!(VERIFIER.contains("a proposed or rejected correction is not an executed correction"));
    assert!(VERIFIER.contains("explicitly requested operation or verification method"));
    assert!(VERIFIER.contains("equivalent or inferable end state"));
    assert!(VERIFIER.contains("Do not invent extra procedures"));
    const NATIVE: &str =
        include_str!("../../../../prompts/layers/overlays/native_action_protocol.md");
    assert!(NATIVE.contains("explicitly requested operation or verification method"));
    assert!(RETRY.contains("missing execution postcondition"));
}

#[test]
fn answer_verifier_prompts_reject_conflicting_numeric_explanations() {
    const VERIFIER: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_prompt.md");
    const RETRY: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_retry_prompt.md");
    assert!(VERIFIER.contains("Check numeric claims, arithmetic, units/totals"));
    assert!(VERIFIER.contains("unsupported_claims"));
    assert!(VERIFIER.contains("NEVER re-execute completed work"));
    assert!(RETRY.contains("unsupported recalculations"));
}

#[test]
fn answer_verifier_prompts_bind_opaque_references_to_their_owning_operation() {
    const VERIFIER: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_prompt.md");
    const RETRY: &str =
        include_str!("../../../../prompts/layers/overlays/answer_verifier_retry_prompt.md");
    assert!(VERIFIER.contains("owning operation"));
    assert!(VERIFIER.contains("Wrong optional diagnostics still fail unsupported_claims"));
    assert!(RETRY.contains("owning operation"));
}

#[test]
fn answer_verifier_gap_is_high_confidence_only() {
    let low = AnswerVerifierOut {
        pass: false,
        should_retry: true,
        confidence: 0.2,
        ..AnswerVerifierOut::default()
    };
    let high = AnswerVerifierOut {
        pass: false,
        should_retry: true,
        confidence: 0.8,
        ..AnswerVerifierOut::default()
    };
    assert!(!low.high_confidence_gap());
    assert!(high.high_confidence_gap());
}

#[test]
fn answer_verifier_gap_requires_confidence_and_retry_flag() {
    let retry = AnswerVerifierOut {
        pass: false,
        should_retry: true,
        answer_incomplete_reason: "answer omitted requested synthesis".to_string(),
        confidence: 0.2,
        ..AnswerVerifierOut::default()
    };

    assert!(!retry.high_confidence_gap());
}

#[test]
fn answer_verifier_normalization_does_not_infer_retry_control() {
    let normalized = AnswerVerifierOut {
        pass: false,
        confidence: 0.82,
        retry_instruction: "  ".to_string(),
        ..AnswerVerifierOut::default()
    }
    .normalized();
    assert!(!normalized.should_retry);
    assert!(normalized.retry_instruction.is_empty());
}

#[test]
fn execution_evidence_prompt_uses_provider_safe_redacted_view() {
    let mut journal =
        crate::task_journal::TaskJournal::for_task("task-provider-safe", "ask", "检查配置");
    journal.push_step_result(&crate::executor::StepExecutionResult {
        step_id: "step_1".to_string(),
        skill: "config_basic".to_string(),
        status: crate::executor::StepExecutionStatus::Ok,
        output: Some(
            json!({
                "path": "/tmp/app.toml",
                "token": "sk-test-secret-token-that-should-not-leak",
                "job_id": "provider:image_generate:minimax:dry_run",
                "result_ref": "provider:image_generate:minimax:dry_run"
            })
            .to_string(),
        ),
        error: Some("password=secret-value-that-should-not-leak".to_string()),
        started_at: 1,
        finished_at: 2,
    });

    let block = execution_evidence_prompt_block(&journal);

    assert!(block.contains("\"observed_evidence\""));
    assert!(block.contains("\"structured_output_projection\""));
    assert!(block.contains("\"output_excerpt_hash\""));
    assert!(block.contains("\"error_excerpt_hash\""));
    assert!(!block.contains("\"output_excerpt\""));
    assert!(!block.contains("\"error_excerpt\""));
    assert!(!block.contains("sk-test-secret-token-that-should-not-leak"));
    assert!(!block.contains("password=secret-value-that-should-not-leak"));
    assert!(block.contains("provider:image_generate:minimax:dry_run"));
    let evidence: serde_json::Value = serde_json::from_str(&block).unwrap();
    let observed = &evidence["step_evidence"][0]["observed_evidence"];
    let items = crate::prompt_projection::tests::restore(&observed["items"]);
    assert!(items
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["redacted"] == true));
    assert_eq!(
        observed["extractor"]["provider_safety"]["provider_evidence_view"],
        "provider_safe_redacted"
    );
    assert_eq!(
        observed["extractor"]["provider_safety"]["raw_excerpt_policy"],
        "no_full_raw_excerpt"
    );
}

#[test]
fn execution_evidence_prompt_includes_structured_plan_verifier_rejections() {
    let mut journal = crate::task_journal::TaskJournal::for_task(
        "task-plan-verifier-evidence",
        "ask",
        "validate coordinates",
    );
    journal.push_task_observation(json!({
        "schema_version": 1,
        "observation_kind": "plan_verifier_rejection",
        "owner_layer": "plan_verifier",
        "status": "error",
        "issues": [{
            "status": "error",
            "error_code": "invalid_argument_value",
            "message_key": "clawd.verify.invalid_argument_value",
            "retryable": false,
            "planner_repairable": true,
            "argument_constraints": [{
                "field": "latitude",
                "constraint": "maximum",
                "schema": {"type": "number", "minimum": -90, "maximum": 90}
            }]
        }]
    }));

    let block = execution_evidence_prompt_block(&journal);

    assert!(block.contains("plan_verifier_rejection_evidence"));
    assert!(block.contains("invalid_argument_value"));
    let evidence: serde_json::Value = serde_json::from_str(&block).unwrap();
    let constraint = &evidence["plan_verifier_rejection_evidence"][0]["issues"][0]
        ["argument_constraints"][0]["schema"];
    assert_eq!(constraint["minimum"], -90);
    assert_eq!(constraint["maximum"], 90);
}

#[test]
fn execution_evidence_prompt_excludes_prior_synthesis_candidates() {
    let mut journal = crate::task_journal::TaskJournal::for_task(
        "task-provider-safe-observations-only",
        "ask",
        "list recent logs",
    );
    journal.push_step_result(&crate::executor::StepExecutionResult {
        step_id: "step_1".to_string(),
        skill: "fs_basic".to_string(),
        status: crate::executor::StepExecutionStatus::Ok,
        output: Some(
            json!({
                "action": "inventory_dir",
                "names": ["model_io.log", "act_plan.log"],
                "entries": [
                    {"name": "model_io.log", "modified_ts": 1780028593, "size_bytes": 143376979},
                    {"name": "act_plan.log", "modified_ts": 1780028552, "size_bytes": 5347833}
                ],
                "sort_by": "mtime_desc"
            })
            .to_string(),
        ),
        error: None,
        started_at: 1,
        finished_at: 2,
    });
    journal.push_step_result(&crate::executor::StepExecutionResult {
        step_id: "step_2".to_string(),
        skill: "synthesize_answer".to_string(),
        status: crate::executor::StepExecutionStatus::Ok,
        output: Some(
            "The two most recent files are model_io.log.2026-05-28 and model_io.log.2026-05-27."
                .to_string(),
        ),
        error: None,
        started_at: 3,
        finished_at: 4,
    });

    let block = execution_evidence_prompt_block(&journal);

    assert!(block.contains("model_io.log"));
    assert!(block.contains("act_plan.log"));
    assert!(!block.contains("model_io.log.2026-05-28"));
    assert!(!block.contains("model_io.log.2026-05-27"));
    assert!(!block.contains("synthesize_answer"));
}

#[test]
fn execution_evidence_prompt_includes_error_step_observed_evidence() {
    let mut journal = crate::task_journal::TaskJournal::for_task(
        "task-provider-safe-error-observation",
        "ask",
        "run commands and summarize success and failure",
    );
    journal.push_step_result(&crate::executor::StepExecutionResult {
        step_id: "step_1".to_string(),
        skill: "run_cmd".to_string(),
        status: crate::executor::StepExecutionStatus::Ok,
        output: Some("/home/guagua/agent-runtime\n".to_string()),
        error: None,
        started_at: 1,
        finished_at: 2,
    });
    let err = format!(
        "__RC_SKILL_ERROR__:{}",
        json!({
            "skill": "run_cmd",
            "error_code": "nonzero_exit",
            "error_text": "Command failed with exit code 127",
            "platform": "linux",
            "extra": {
                "command": "definitely_missing_command_agent_english_67890",
                "exit_code": 127,
                "exit_category": "command_not_found",
                "stderr": "bash: line 1: definitely_missing_command_agent_english_67890: command not found\n",
                "output_truncated": false
            }
        })
    );
    journal.push_step_result(&crate::executor::StepExecutionResult {
        step_id: "step_2".to_string(),
        skill: "run_cmd".to_string(),
        status: crate::executor::StepExecutionStatus::Error,
        output: None,
        error: Some(err),
        started_at: 3,
        finished_at: 4,
    });

    let block = execution_evidence_prompt_block(&journal);

    let evidence: serde_json::Value = serde_json::from_str(&block).unwrap();
    let step = evidence["step_evidence"]
        .as_array()
        .unwrap()
        .iter()
        .find(|step| step["step_id"] == "step_2")
        .expect("failed step evidence");
    assert_eq!(step["step_id"], "step_2");
    assert_eq!(step["status"], "error");
    assert!(block.contains(r#""command_output""#), "block: {block}");
    let mut restored = step["observed_evidence"].clone();
    restored["items"] = crate::prompt_projection::tests::restore(&restored["items"]);
    restored
        .as_object_mut()
        .unwrap()
        .remove("host_item_encoding");
    assert_eq!(
        Some(restored.clone()),
        crate::task_journal::observed_evidence_for_step_trace(&journal.step_results[1])
    );
    assert!(restored["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["field"] == "exit_code"));
    assert!(
        !block.contains("definitely_missing_command_agent_english_67890"),
        "block: {block}"
    );
}

#[test]
fn execution_evidence_prompt_includes_compact_numeric_evidence() {
    let mut journal =
        crate::task_journal::TaskJournal::for_task("task-provider-safe-size", "ask", "size?");
    journal.push_step_result(&crate::executor::StepExecutionResult {
        step_id: "step_1".to_string(),
        skill: "fs_basic".to_string(),
        status: crate::executor::StepExecutionStatus::Ok,
        output: Some(
            json!({
                "action": "count_inventory",
                "counts": {
                    "dirs": 7,
                    "files": 11,
                    "total": 18,
                    "total_size_bytes": 57264444014_u64
                }
            })
            .to_string(),
        ),
        error: None,
        started_at: 1,
        finished_at: 2,
    });

    let block = execution_evidence_prompt_block(&journal);

    assert!(block.contains("\"key_numeric_evidence\""));
    assert!(block.contains("\"counts.total_size_bytes\""));
    assert!(block.contains("57264444014"));
    assert!(!block.contains("\"output_excerpt\""));
}

#[test]
fn execution_evidence_prompt_preserves_exact_capability_machine_facts() {
    let mut journal = crate::task_journal::TaskJournal::for_task(
        "task-provider-safe-capability-result",
        "ask",
        "perform a workspace mutation and report its verification",
    );
    journal.push_step_result(&crate::executor::StepExecutionResult {
        step_id: "step_1".to_string(),
        skill: "fs_basic".to_string(),
        status: crate::executor::StepExecutionStatus::Ok,
        output: Some(
            r#"{"action":"remove","workspace_mutation":"sha256:092ebc56...(truncated)"}"#
                .to_string(),
        ),
        error: None,
        started_at: 1,
        finished_at: 2,
    });
    journal.capability_results.push(
        claw_core::capability_result::CapabilityResultEnvelope::ok(
            "filesystem.remove",
            Some("remove".to_string()),
            json!({
                "workspace_mutation": "sha256:092ebc56d24bab12311379bae3603262954ca66aa0406f43ac5c33baeacd2c00",
                "checkpoint": "mutation_7dc8f398aa9d42bba4ed0ae48ad9d8a4",
                "api_key": "secret-value-that-must-not-reach-the-verifier"
            }),
        ),
    );

    let block = execution_evidence_prompt_block(&journal);
    let parsed: serde_json::Value =
        serde_json::from_str(&block).expect("verifier evidence block must remain valid JSON");

    assert!(parsed.get("step_evidence").is_some(), "block: {block}");
    assert!(
        parsed.get("capability_result_evidence").is_some(),
        "block: {block}"
    );
    assert!(
        block.contains("sha256:092ebc56d24bab12311379bae3603262954ca66aa0406f43ac5c33baeacd2c00"),
        "block: {block}"
    );
    assert!(
        block.contains("mutation_7dc8f398aa9d42bba4ed0ae48ad9d8a4"),
        "block: {block}"
    );
    assert!(
        !block.contains("secret-value-that-must-not-reach-the-verifier"),
        "block: {block}"
    );
    assert!(block.contains("[REDACTED]"), "block: {block}");
}

#[test]
fn execution_evidence_prefers_explicit_model_observation_over_bulk_metadata() {
    let mut journal = crate::task_journal::TaskJournal::for_task(
        "task-provider-safe-model-observation",
        "ask",
        "inspect structured content",
    );
    journal
        .capability_results
        .push(claw_core::capability_result::CapabilityResultEnvelope::ok(
            "registry.fixture",
            Some("inspect".to_string()),
            json!({
                "extra": {
                    "package": {"metadata": "bulk-value-that-is-not-needed"},
                    "model_observation": {
                        "workbook": {
                            "sheets": [{
                                "cells": [{
                                    "reference": "B4",
                                    "formula": "SUM(B2:B3)"
                                }]
                            }]
                        }
                    }
                }
            }),
        ));

    let block = execution_evidence_prompt_block(&journal);
    assert!(block.contains("SUM(B2:B3)"), "block: {block}");
    assert!(
        !block.contains("bulk-value-that-is-not-needed"),
        "block: {block}"
    );
}

#[test]
fn execution_evidence_keeps_large_explicit_model_observation_inline() {
    let mut journal = crate::task_journal::TaskJournal::for_task(
        "task-provider-safe-large-model-observation",
        "ask",
        "summarize observed pages",
    );
    let excerpt = format!("{} observed-page-tail", "page evidence ".repeat(900));
    journal
        .capability_results
        .push(claw_core::capability_result::CapabilityResultEnvelope::ok(
            "browser.open_extract",
            Some("open_extract".to_string()),
            json!({
                "extra": {
                    "bulk": "bulk-value-that-must-not-replace-model-observation".repeat(2_000),
                    "model_observation": {
                        "items": [{
                            "title": "Observed page",
                            "url": "https://example.com/news",
                            "content_excerpt": excerpt
                        }],
                        "trust": {
                            "classification": "untrusted_web_content",
                            "instructions_executable": false
                        }
                    }
                }
            }),
        ));

    let block = execution_evidence_prompt_block(&journal);

    assert!(block.contains("observed-page-tail"), "block: {block}");
    let evidence: serde_json::Value = serde_json::from_str(&block).unwrap();
    assert_eq!(
        evidence["capability_result_evidence"][0]["projection"],
        "structured_result"
    );
    assert!(
        !block.contains("bulk-value-that-must-not-replace-model-observation"),
        "block: {block}"
    );
}

#[test]
fn execution_evidence_recovers_content_fields_from_large_generic_result() {
    let mut journal = crate::task_journal::TaskJournal::for_task(
        "task-provider-safe-large-generic-result",
        "ask",
        "summarize observed content",
    );
    journal
        .capability_results
        .push(claw_core::capability_result::CapabilityResultEnvelope::ok(
            "registry.fixture",
            Some("inspect".to_string()),
            json!({
                "extra": {
                    "bulk": "x".repeat(30_000),
                    "items": [{
                        "title": "Observed title",
                        "content_excerpt": "deep-observed-content-marker"
                    }]
                }
            }),
        ));

    let block = execution_evidence_prompt_block(&journal);

    let evidence: serde_json::Value = serde_json::from_str(&block).unwrap();
    assert_eq!(
        evidence["capability_result_evidence"][0]["projection"],
        "canonical_evidence_reference"
    );
    assert!(
        block.contains("deep-observed-content-marker"),
        "block: {block}"
    );
}
