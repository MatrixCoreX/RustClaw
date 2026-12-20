//! Model-only lossless references; the checkpoint ledger remains unchanged.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub(super) fn project(ledger: &str, last_observation: &str) -> String {
    let last = last_observation.trim();
    if last.chars().count() < 512 {
        return ledger.to_string();
    }
    let Ok(mut value) = serde_json::from_str::<Value>(ledger) else {
        return ledger.to_string();
    };
    let rows = if value.is_array() {
        value.as_array_mut()
    } else {
        value
            .get_mut("recent_attempts")
            .and_then(Value::as_array_mut)
    };
    let Some(row) = rows
        .and_then(|rows| rows.last_mut())
        .and_then(Value::as_object_mut)
    else {
        return ledger.to_string();
    };
    if row.contains_key("observed_output_reference") {
        return ledger.to_string();
    }
    let Some(excerpt) = row.get("observed_output").and_then(Value::as_str) else {
        return ledger.to_string();
    };
    if excerpt.chars().count() < 512 {
        return ledger.to_string();
    }
    let projection = if excerpt == last {
        "identity"
    } else if excerpt == crate::truncate_for_agent_trace(last) {
        "agent_trace_v1"
    } else {
        return ledger.to_string();
    };
    let reference = json!({"schema_version":1,"source":"LAST_TOOL_OR_MODEL_OUTPUT",
        "projection":projection,"scope":"value_excerpt_only",
        "excerpt_chars":excerpt.chars().count(),
        "excerpt_sha256":format!("sha256:{:x}",Sha256::digest(excerpt.as_bytes()))});
    row.remove("observed_output");
    row.insert("observed_output_reference".into(), reference);
    value.to_string()
}

/// Reference an exact tool definition already present on this request.
/// The original observation and the executable schema remain authoritative.
pub(super) fn compact_repair_schema<'a>(
    request: &mut super::ModelTurnRequest,
    signal: &'a str,
) -> std::borrow::Cow<'a, str> {
    let original = std::borrow::Cow::Borrowed(signal);
    if signal.len() < 512 {
        return original;
    }
    let Ok(mut value) = serde_json::from_str::<Value>(signal) else {
        return original;
    };
    let Some(name) = value
        .pointer("/protocol_observation/tool_name")
        .and_then(Value::as_str)
    else {
        return original;
    };
    let mut matches = request.tools.iter().filter(|t| t.name == name);
    let Some(tool) = matches.next() else {
        return original;
    };
    if matches.next().is_some() || !tool.input_schema.is_object() {
        return original;
    }
    let Some(constraints) = value
        .pointer_mut("/protocol_observation/argument_constraints")
        .and_then(Value::as_object_mut)
    else {
        return original;
    };
    if constraints.get("exact_call_schema") != Some(&tool.input_schema)
        || constraints.contains_key("exact_call_schema_ref")
    {
        return original;
    }
    constraints.remove("exact_call_schema");
    constraints.insert(
        "exact_call_schema_ref".into(),
        json!({
            "source":"request.tools","name":tool.name,"field":"input_schema"
        }),
    );
    let compact = value.to_string();
    if compact.len() + 256 >= signal.len() {
        return original;
    }
    let Some(last) = request.messages.last_mut() else {
        return original;
    };
    if last != &super::ModelMessage::text(super::ModelRole::User, signal) {
        return original;
    }
    *last = super::ModelMessage::text(super::ModelRole::User, &compact);
    std::borrow::Cow::Owned(compact)
}

#[cfg(test)]
#[path = "native_ledger_projection_tests.rs"]
mod tests;
