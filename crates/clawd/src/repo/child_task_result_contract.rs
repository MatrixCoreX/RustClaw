use serde_json::{json, Value};
#[path = "child_result_schema.rs"]
mod result_schema;

pub(crate) fn bounded_argument_schema_supported(schema: &Value) -> bool {
    schema.get("type").and_then(Value::as_str) == Some("object")
        && result_schema::supported(schema, 0)
        && bounded_argument_schema_validation_issues(schema).is_empty()
}

pub(crate) fn bounded_argument_schema_validation_issues(schema: &Value) -> Vec<Value> {
    if schema.to_string().len() > 16 * 1024 {
        return vec![json!({"path":"","reason":"argument_schema_size_limit"})];
    }
    let mut issues = Vec::new();
    result_schema::diagnose(schema, "", 0, &mut issues);
    if schema.get("type").and_then(Value::as_str) != Some("object") {
        issues.push(json!({"path":"/type","reason":"expected_object_argument_schema"}));
    }
    let required = schema.get("required").and_then(Value::as_array);
    if required.is_none_or(Vec::is_empty) {
        issues.push(json!({"path":"/required","reason":"nonempty_required_arguments_missing"}));
    }
    argument_property_issues(schema, "", 0, &mut issues);
    issues.truncate(16);
    issues
}

fn argument_property_issues(schema: &Value, path: &str, depth: usize, issues: &mut Vec<Value>) {
    if depth > 8 || issues.len() >= 16 {
        return;
    }
    if let Some(required) = schema.get("required").and_then(Value::as_array) {
        for name in required.iter().filter_map(Value::as_str) {
            let property = schema.get("properties").and_then(|v| v.get(name));
            let bound = property.and_then(Value::as_object).is_some_and(|v| {
                [
                    "enum",
                    "minimum",
                    "maximum",
                    "minLength",
                    "maxLength",
                    "minItems",
                    "maxItems",
                ]
                .iter()
                .any(|key| v.contains_key(*key))
                    || v.get("required")
                        .and_then(Value::as_array)
                        .is_some_and(|r| !r.is_empty())
            });
            if !bound {
                let escaped = name.replace('~', "~0").replace('/', "~1");
                issues.push(json!({"path":format!("{path}/properties/{escaped}"),
                    "reason":"required_argument_value_constraint_missing",
                    "expected":"enum_or_value_bound","required_argument":name}));
                if issues.len() >= 16 {
                    return;
                }
            }
        }
    }
    if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
        for (name, property) in properties {
            let escaped = name.replace('~', "~0").replace('/', "~1");
            argument_property_issues(
                property,
                &format!("{path}/properties/{escaped}"),
                depth + 1,
                issues,
            );
        }
    }
    if let Some(items) = schema.get("items") {
        argument_property_issues(items, &format!("{path}/items"), depth + 1, issues);
    }
}

pub(crate) fn bounded_argument_schema_matches(schema: &Value, args: &Value) -> bool {
    bounded_argument_schema_supported(schema) && result_schema::matches(schema, args)
}

pub(crate) fn child_result_contract_supported(contract: &Value) -> bool {
    if !contract.is_object() {
        return false;
    }
    if contract
        .get("schema_version")
        .is_some_and(|v| v.as_u64() != Some(1))
    {
        return false;
    }
    if let Some(schema) = contract.get("result_schema") {
        if contract.get("schema_version").and_then(Value::as_u64) != Some(1)
            || !result_schema::supported(schema, 0)
        {
            return false;
        }
    }
    contract.get("evidence_field").is_none_or(|field| {
        field
            .as_str()
            .is_some_and(|s| !s.is_empty() && s.len() <= 128)
    })
}

/// Advisory field diagnostics; the strict admission predicate above remains authoritative.
pub(crate) fn child_result_contract_validation_issues(contract: &Value) -> Vec<Value> {
    if child_result_contract_supported(contract) {
        return Vec::new();
    }
    let mut issues = Vec::new();
    if !contract.is_object() {
        return vec![json!({"path":"", "reason":"expected_object"})];
    }
    if (contract.get("result_schema").is_some() || contract.get("schema_version").is_some())
        && contract.get("schema_version").and_then(Value::as_u64) != Some(1)
    {
        issues.push(
            json!({"path":"/schema_version", "reason":"expected_integer_version", "expected":1}),
        );
    }
    if let Some(schema) = contract.get("result_schema") {
        result_schema::diagnose(schema, "/result_schema", 0, &mut issues);
    }
    if contract.get("evidence_field").is_some_and(|field| {
        !field
            .as_str()
            .is_some_and(|s| !s.is_empty() && s.len() <= 128)
    }) {
        issues.push(json!({"path":"/evidence_field", "reason":"expected_nonempty_string"}));
    }
    if issues.is_empty() {
        issues.push(json!({"path":"/result_schema", "reason":"unsupported_schema_shape_or_bound"}));
    }
    issues.truncate(16);
    issues
}

pub(crate) fn child_evidence_contract_valid(
    payload: &Value,
    answer: &str,
    journal: &crate::task_journal::TaskJournal,
) -> bool {
    let successful_steps = journal
        .step_results
        .iter()
        .filter(|step| step.status == crate::executor::StepExecutionStatus::Ok)
        .map(|step| step.step_id.as_str())
        .collect::<Vec<_>>();
    child_evidence_refs_valid(payload, answer, &successful_steps)
}

pub(crate) fn child_evidence_refs_valid(
    payload: &Value,
    answer: &str,
    successful_steps: &[&str],
) -> bool {
    let Some(contract) = child_machine_result_contract(payload) else {
        return true;
    };
    let Some(field) = contract.get("evidence_field").and_then(Value::as_str) else {
        return true;
    };
    let Some(result) = validated_child_structured_result(payload, &json!({"text":answer})) else {
        return false;
    };
    let Some(refs) = result.get(field).and_then(Value::as_array) else {
        return false;
    };
    !refs.is_empty()
        && refs.len() <= 128
        && refs.iter().all(|reference| {
            reference
                .as_str()
                .and_then(|s| s.strip_prefix("step:"))
                .is_some_and(|id| successful_steps.contains(&id))
        })
}

pub(crate) fn child_result_contract_for_task(task: &crate::ClaimedTask) -> Option<Value> {
    let payload: Value = serde_json::from_str(&task.payload_json).ok()?;
    child_machine_result_contract(&payload).cloned()
}

pub(crate) fn child_machine_result_valid_for_task(task: &crate::ClaimedTask, answer: &str) -> bool {
    let Ok(payload) = serde_json::from_str::<Value>(&task.payload_json) else {
        return false;
    };
    child_machine_result_contract(&payload).is_some()
        && validated_child_structured_result(&payload, &json!({"text":answer})).is_some()
}

/// Eligibility only: hypothetically decode existing field values, then require
/// the complete original contract. Never return or deliver the decoded object.
/// Missing facts, null required values, and unrelated schema errors stay rejected.
pub(crate) fn child_result_encoding_repairable(task: &crate::ClaimedTask, answer: &str) -> bool {
    if answer.len() > MAX_STRUCTURED_RESULT_BYTES {
        return false;
    }
    let Ok(payload) = serde_json::from_str::<Value>(&task.payload_json) else {
        return false;
    };
    let Some(contract) = child_machine_result_contract(&payload) else {
        return false;
    };
    if !child_result_contract_supported(contract) {
        return false;
    }
    let Some(properties) = contract
        .pointer("/result_schema/properties")
        .and_then(Value::as_object)
    else {
        return false;
    };
    let parsed = serde_json::from_str::<Value>(answer.trim())
        .ok()
        .or_else(|| {
            crate::extract_first_json_value_any(answer).and_then(|v| serde_json::from_str(&v).ok())
        });
    let Some(mut candidate) = parsed else {
        return false;
    };
    let Some(fields) = candidate.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    for (name, value) in fields.iter_mut().take(128) {
        let Some(schema) = properties.get(name) else {
            continue;
        };
        if result_schema::matches(schema, value) {
            continue;
        }
        let Some(encoded) = value.as_str() else {
            continue;
        };
        let Ok(decoded) = serde_json::from_str::<Value>(encoded.trim()) else {
            continue;
        };
        if result_schema::matches(schema, &decoded) {
            *value = decoded;
            changed = true;
        }
    }
    changed
        && validated_child_structured_result(&payload, &json!({"text":candidate.to_string()}))
            .is_some()
}

/// Machine-only, bounded diagnostics for an already-admitted child result.
/// These hints never coerce the candidate or replace strict terminal validation.
pub(crate) fn child_result_candidate_validation_issues(
    task: &crate::ClaimedTask,
    answer: &str,
) -> Vec<Value> {
    let Some(contract) = child_result_contract_for_task(task) else {
        return Vec::new();
    };
    if answer.len() > MAX_STRUCTURED_RESULT_BYTES {
        return vec![json!({"path":"", "reason":"candidate_size_limit", "maximum_bytes":32*1024})];
    }
    let parsed = serde_json::from_str::<Value>(answer.trim())
        .ok()
        .or_else(|| {
            crate::extract_first_json_value_any(answer).and_then(|v| serde_json::from_str(&v).ok())
        });
    let Some(candidate) = parsed.as_ref().and_then(Value::as_object) else {
        return vec![json!({"path":"", "reason":"expected_json_object", "expected_type":"object"})];
    };
    let mut issues = Vec::new();
    let required = contract
        .get("required_keys")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .chain(
            contract
                .pointer("/result_schema/required")
                .and_then(Value::as_array)
                .into_iter()
                .flatten(),
        );
    for key in required.take(64).filter_map(Value::as_str) {
        let missing = !candidate.contains_key(key);
        let null = contract.get("allow_partial").and_then(Value::as_bool) == Some(false)
            && candidate.get(key).is_some_and(Value::is_null);
        if missing || null {
            let key: String = key.chars().take(128).collect();
            issues.push(
                json!({"path":format!("/{}",key.replace('~',"~0").replace('/',"~1")),
                "reason":if missing {"required_field_missing"} else {"required_non_null_field"}}),
            );
            if issues.len() == 16 {
                return issues;
            }
        }
    }
    if let Some(properties) = contract
        .pointer("/result_schema/properties")
        .and_then(Value::as_object)
    {
        for (key, schema) in properties.iter().take(64) {
            let Some(value) = candidate.get(key) else {
                continue;
            };
            if !result_schema::matches(schema, value) {
                let key: String = key.chars().take(128).collect();
                let expected = schema.get("type").map(|t| {
                    if let Some(types) = t.as_array() {
                        Value::Array(types.iter().take(8).cloned().collect())
                    } else {
                        t.clone()
                    }
                });
                let actual = match value {
                    Value::Null => "null",
                    Value::Bool(_) => "boolean",
                    Value::Number(_) => "number",
                    Value::String(_) => "string",
                    Value::Array(_) => "array",
                    Value::Object(_) => "object",
                };
                issues.push(json!({"path":format!("/{}",key.replace('~',"~0").replace('/',"~1")),
                    "reason":"field_schema_mismatch", "expected_type":expected, "actual_type":actual}));
                if issues.len() == 16 {
                    return issues;
                }
            }
        }
    }
    if issues.is_empty() && !child_machine_result_valid_for_task(task, answer) {
        issues.push(json!({"path":"", "reason":"candidate_contract_mismatch"}));
    }
    issues
}

fn child_machine_result_contract(payload: &Value) -> Option<&Value> {
    if !super::is_child_subagent_payload(payload) {
        return None;
    }
    let contract = payload.pointer("/child_task_contract/result_contract")?;
    (contract.get("output_format").and_then(Value::as_str) == Some("machine_json"))
        .then_some(contract)
}

pub(crate) fn child_result_contract_failure(payload: &Value, answer: &str) -> Option<Value> {
    child_machine_result_contract(payload)?;
    validated_child_structured_result(payload, &json!({"text": answer}))
        .is_none()
        .then(|| {
            json!({
                "schema_version": 1,
                "owner_layer": "child_task_result_contract",
                "status": "failed",
                "error_code": "child_task_result_contract_invalid",
                "message_key": "child_task.result_contract_invalid",
                "reason_code": "child_task_result_contract_invalid",
                "status_code": "child_task_result_contract_invalid",
                "retryable": false,
                "side_effect_applied": false,
                "recovery_action": "parent_review_child_result",
            })
        })
}

const MAX_STRUCTURED_RESULT_BYTES: usize = 32 * 1024;

// Stop serializing as soon as the envelope is too large. This also bounds
// direct objects before any projection clones their nested values.
fn fits_result_budget(value: &Value) -> bool {
    struct ByteBudget(usize);
    impl std::io::Write for ByteBudget {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_sub(bytes.len())
                .ok_or(std::io::ErrorKind::WriteZero)?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(ByteBudget(MAX_STRUCTURED_RESULT_BYTES), value).is_ok()
}

pub(crate) fn validated_child_structured_result(
    payload: &Value,
    result_json: &Value,
) -> Option<Value> {
    let result_contract = payload.pointer("/child_task_contract/result_contract")?;
    if result_contract.get("output_format").and_then(Value::as_str) != Some("machine_json") {
        return None;
    }
    if !child_result_contract_supported(result_contract) {
        return None;
    }
    // Only the host's frozen execution payload selects projection semantics.
    // Persisted children without this marker retain their legacy field filter.
    let projection_version = match payload.pointer("/child_execution/result_projection_version") {
        None => 1,
        Some(version) => version
            .as_u64()
            .filter(|version| matches!(*version, 1 | 2))?,
    };
    let required_keys = match result_contract.get("required_keys") {
        None => Vec::new(),
        Some(keys) => keys
            .as_array()?
            .iter()
            .map(|key| key.as_str().map(str::trim).filter(|key| !key.is_empty()))
            .collect::<Option<Vec<_>>>()?,
    };
    let complete_fields_required = result_contract
        .get("allow_partial")
        .and_then(Value::as_bool)
        == Some(false);

    let candidate_strings = [
        result_json.get("text").and_then(Value::as_str),
        result_json
            .pointer("/final_result_json/text")
            .and_then(Value::as_str),
        result_json
            .pointer("/task_journal/summary/final_answer")
            .and_then(Value::as_str),
    ];
    let direct_candidates = [
        result_json.get("structured_result"),
        result_json.pointer("/child_model_result/result"),
        result_json.pointer("/final_result_json/structured_result"),
    ];

    direct_candidates
        .into_iter()
        .flatten()
        .map(std::borrow::Cow::Borrowed)
        .chain(
            candidate_strings
                .into_iter()
                .flatten()
                .filter(|candidate| candidate.len() <= MAX_STRUCTURED_RESULT_BYTES)
                .filter_map(|candidate| {
                    serde_json::from_str::<Value>(candidate.trim())
                        .ok()
                        .or_else(|| {
                            crate::extract_first_json_value_any(candidate)
                                .and_then(|json| serde_json::from_str::<Value>(&json).ok())
                        })
                })
                .map(std::borrow::Cow::Owned),
        )
        .find_map(|candidate| {
            let candidate = candidate.as_ref();
            if !fits_result_budget(candidate) {
                return None;
            }
            let source = candidate.as_object()?;
            if result_contract
                .get("result_schema")
                .is_some_and(|schema| !result_schema::matches(schema, candidate))
            {
                return None;
            }
            if required_keys.iter().any(|key| {
                source
                    .get(*key)
                    .is_none_or(|value| complete_fields_required && value.is_null())
            }) {
                return None;
            }
            let projected = if required_keys.is_empty() || projection_version == 2 {
                source.clone()
            } else {
                let mut projected = required_keys
                    .iter()
                    .map(|key| {
                        source
                            .get(*key)
                            .filter(|value| !complete_fields_required || !value.is_null())
                            .cloned()
                            .map(|value| ((*key).to_string(), value))
                    })
                    .collect::<Option<serde_json::Map<String, Value>>>()?;
                // Required keys are a completeness check, not a whitelist that drops
                // validated optional findings explicitly declared by the contract.
                let properties = result_contract
                    .pointer("/result_schema/properties")
                    .and_then(Value::as_object);
                let evidence_field = result_contract
                    .get("evidence_field")
                    .and_then(Value::as_str);
                for (key, value) in source {
                    if properties.is_some_and(|fields| fields.contains_key(key))
                        || evidence_field == Some(key.as_str())
                    {
                        projected.insert(key.clone(), value.clone());
                    }
                }
                projected
            };
            // Projection only retains existing fields of the bounded object.
            Some(Value::Object(projected))
        })
}

#[cfg(test)]
#[path = "child_task_result_contract_tests.rs"]
mod tests;
