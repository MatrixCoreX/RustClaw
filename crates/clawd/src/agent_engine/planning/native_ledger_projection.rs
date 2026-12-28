//! Model-only lossless references; the checkpoint ledger remains unchanged.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub(super) fn project(ledger: &str, last_observation: &str) -> String {
    if ledger.len() < 512 {
        return ledger.to_owned();
    }
    let Ok(mut value) = serde_json::from_str::<Value>(ledger) else {
        return ledger.to_owned();
    };
    let rows = match &mut value {
        Value::Array(rows) => rows,
        Value::Object(view) => match view.get_mut("recent_attempts") {
            Some(Value::Array(rows)) => rows,
            _ => return ledger.to_owned(),
        },
        _ => return ledger.to_owned(),
    };
    let last = last_observation.trim();
    let mut replacements = Vec::new();
    // Only point at an earlier literal in this request. Never resolve an
    // existing reference, use nested untrusted fields or collapse attempts.
    let mut literals = std::collections::BTreeMap::new();
    for (index, row) in rows.iter().enumerate() {
        if row.get("observed_output_reference").is_some() {
            continue;
        }
        let Some(excerpt) = row.get("observed_output").and_then(Value::as_str) else {
            continue;
        };
        if excerpt.len() < 512 || excerpt.chars().take(512).count() < 512 {
            continue;
        }
        let projection = if index + 1 != rows.len() {
            None
        } else if excerpt == last {
            Some("identity")
        } else if excerpt == crate::truncate_for_agent_trace(last) {
            Some("agent_trace_v1")
        } else {
            None
        };
        let mut reference = if let Some(projection) = projection {
            json!({"source":"LAST_TOOL_OR_MODEL_OUTPUT","projection":projection})
        } else {
            let (Some(action), Some(args)) =
                (row["action_ref"].as_str(), row["args_fingerprint"].as_str())
            else {
                continue;
            };
            if action.is_empty() || args.is_empty() {
                continue;
            }
            let source = *literals.entry((action, args, excerpt)).or_insert(index);
            if source == index {
                continue;
            }
            json!({"source":"ATTEMPT_LEDGER","source_index":source,"projection":"identity"})
        };
        reference["schema_version"] = json!(1);
        reference["scope"] = json!("value_excerpt_only");
        reference["excerpt_chars"] = json!(excerpt.chars().count());
        reference["excerpt_sha256"] =
            json!(format!("sha256:{:x}", Sha256::digest(excerpt.as_bytes())));
        replacements.push((index, reference));
    }
    if replacements.is_empty() {
        return ledger.to_owned();
    }
    for (index, reference) in replacements {
        if let Some(row) = rows[index].as_object_mut() {
            row.remove("observed_output");
            row.insert("observed_output_reference".into(), reference);
        }
    }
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
