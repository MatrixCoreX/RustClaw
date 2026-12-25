//! Deduplicate only a complete, identical subset of one observed result.
//! The canonical evidence and journal are never changed or skipped.
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(super) fn reference_exact_projections(steps: &mut [Value], results: &[Value]) {
    let mut index = BTreeMap::new();
    for result in results {
        if let Some(id) = result["step_id"].as_str().filter(|k| !k.is_empty()) {
            index
                .entry(id)
                .and_modify(|v| *v = None)
                .or_insert(Some(result));
        }
    }
    for step in steps {
        if step["status"] != "ok" {
            continue;
        }
        let Some(id) = step["step_id"].as_str() else {
            continue;
        };
        let Some(Some(result)) = index.get(id) else {
            continue;
        };
        let body = &result["result"];
        if result["projection"] != "structured_result"
            || body["status"] != "ok"
            || body["effect"] != "observe"
            || body["provenance"]["step_id"] != id
            || !result["evidence_id"].is_string()
        {
            continue;
        }
        let Some(extra) = body["data"]["extra"].as_object() else {
            continue;
        };
        let Some(raw) = step["structured_output_projection"]
            .as_str()
            .filter(|s| s.len() > 512)
        else {
            continue;
        };
        let Ok(fields) = serde_json::from_str::<serde_json::Map<String, Value>>(raw) else {
            continue;
        };
        if fields.is_empty() || !fields.iter().all(|(k, v)| extra.get(k) == Some(v)) {
            continue;
        }
        let reference = json!({"evidence_id":result["evidence_id"],"path":"/data/extra",
            "fields":fields.keys().collect::<Vec<_>>()});
        if reference.to_string().len() < raw.len() {
            step.as_object_mut()
                .unwrap()
                .remove("structured_output_projection");
            step["structured_output_reference"] = reference;
        }
    }
}

#[cfg(test)]
#[path = "read_evidence_tests.rs"]
mod tests;
