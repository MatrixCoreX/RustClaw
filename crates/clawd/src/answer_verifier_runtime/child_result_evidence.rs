use serde_json::{json, Value};

use super::*;

pub(super) fn output_contract_for_task(
    route: &AnswerContract,
    task: &ClaimedTask,
    journal: &crate::task_journal::TaskJournal,
    candidate: &str,
) -> String {
    attach_child_output_contract(
        task,
        journal,
        candidate,
        output_contract_prompt_block(route),
    )
}

// Project the frozen transport format even when references are optional.
// Never copy arbitrary fields, instructions or schema examples from the caller.
pub(crate) fn attach_child_output_contract(
    task: &ClaimedTask,
    journal: &crate::task_journal::TaskJournal,
    candidate: &str,
    base: String,
) -> String {
    let Some(contract) = crate::repo::child_tasks::child_result_contract_for_task(task) else {
        return base;
    };
    if !crate::repo::child_tasks::child_result_contract_supported(&contract) {
        return base;
    }
    let mut value: Value = serde_json::from_str(&base).expect("serialized output contract");
    if !value.is_object() {
        return base;
    }
    let keys = contract
        .get("required_keys")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let names: Vec<_> = keys
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|k| !k.is_empty() && k.len() <= 128 && !k.chars().any(char::is_control))
        .take(64)
        .collect();
    value["child_delivery_contract"] = json!({
        "schema_version":1,"output_format":"machine_json",
        "required_keys":names,"key_list_complete":names.len()==keys.len(),
        "candidate_machine_result_valid":crate::repo::child_tasks::child_machine_result_valid_for_task(task,candidate),
    });
    let Some(field) = contract.get("evidence_field").and_then(Value::as_str) else {
        return value.to_string();
    };
    let Ok(payload) = serde_json::from_str::<Value>(&task.payload_json) else {
        return base;
    };
    let successful = journal
        .step_results
        .iter()
        .filter(|step| step.status == crate::executor::StepExecutionStatus::Ok)
        .collect::<Vec<_>>();
    let references = successful
        .iter()
        .filter(|step| step.step_id.len() <= 160)
        .take(128)
        .map(|step| format!("step:{}", step.step_id))
        .collect::<Vec<_>>();
    value["child_result_evidence_contract"] = json!({
        "schema_version":1,
        "source":"host_child_result_contract",
        "evidence_field":field,
        "reference_format":"step:<successful_step_id>",
        "operation_check_reference_format":"journal_step_id",
        "successful_step_references":references,
        "reference_list_complete":references.len()==successful.len(),
        "candidate_machine_result_valid":crate::repo::child_tasks::child_machine_result_valid_for_task(task,candidate),
        "candidate_evidence_refs_valid":crate::repo::child_tasks::child_evidence_contract_valid(&payload,candidate,journal),
    });
    value.to_string()
}

// A language-only rewrite must not discard the fields needed by a parent.
// Admission never substitutes for the verifier's semantic and evidence checks.
pub(crate) fn retry_preserves_child_contract(
    task: &ClaimedTask,
    journal: &crate::task_journal::TaskJournal,
    candidate: &str,
) -> bool {
    if crate::repo::child_tasks::child_result_contract_for_task(task).is_none() {
        return true;
    }
    crate::repo::child_tasks::child_machine_result_valid_for_task(task, candidate)
        && serde_json::from_str::<Value>(&task.payload_json).is_ok_and(|payload| {
            crate::repo::child_tasks::child_evidence_contract_valid(&payload, candidate, journal)
        })
}

#[cfg(test)]
#[path = "child_result_evidence_tests.rs"]
mod tests;
