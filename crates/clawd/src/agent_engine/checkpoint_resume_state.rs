use serde_json::{json, Value};

use super::LoopState;

const CHECKPOINT_RECENT_HISTORY_LIMIT: usize = 128;
const CHECKPOINT_RECENT_OBSERVATION_LIMIT: usize = 128;
const CHECKPOINT_RECENT_STEP_RESULT_LIMIT: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentCheckpointStage {
    Planning,
    ToolExecution,
    Verification,
    PatchReview,
    FinalSynthesis,
}

impl AgentCheckpointStage {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Planning => "planning",
            Self::ToolExecution => "tool_execution",
            Self::Verification => "verification",
            Self::PatchReview => "patch_review",
            Self::FinalSynthesis => "final_synthesis",
        }
    }

    fn from_machine_token(value: &str) -> Option<Self> {
        match value.trim() {
            "planning" => Some(Self::Planning),
            "tool_execution" => Some(Self::ToolExecution),
            "verification" => Some(Self::Verification),
            "patch_review" => Some(Self::PatchReview),
            "final_synthesis" => Some(Self::FinalSynthesis),
            _ => None,
        }
    }
}

pub(crate) fn build_checkpoint_resume_state(
    loop_state: &LoopState,
    stage: AgentCheckpointStage,
) -> Value {
    let provenance = crate::task_journal::checkpoint_step_provenance_records(
        &loop_state.round_traces,
        &loop_state.executed_step_results,
        &loop_state.task_observations,
    );
    let executed_step_provenance = recent_values(&provenance, CHECKPOINT_RECENT_OBSERVATION_LIMIT);
    let history_compact =
        recent_values(&loop_state.history_compact, CHECKPOINT_RECENT_HISTORY_LIMIT);
    let task_observations = recent_values(
        &loop_state.task_observations,
        CHECKPOINT_RECENT_OBSERVATION_LIMIT,
    );
    let executed_step_results = recent_values(
        &loop_state.executed_step_results,
        CHECKPOINT_RECENT_STEP_RESULT_LIMIT,
    );
    let mut snapshot = json!({
        "schema_version": 1,
        "stage": stage.as_str(),
        "loaded_capability_skills": loop_state
            .loaded_capability_skills
            .iter()
            .cloned()
            .collect::<Vec<_>>(),
        "loaded_mcp_capabilities": loop_state
            .loaded_mcp_capabilities
            .iter()
            .cloned()
            .collect::<Vec<_>>(),
        "active_capability_scopes": loop_state.active_capability_scopes,
        "source_scope": loop_state.source_scope,
        "output_contract": loop_state.output_contract,
        "round_traces": loop_state.round_traces,
        "last_output": loop_state.last_output,
        "history_compact": history_compact,
        "task_observations": task_observations,
        "subagent_scope_repairs": loop_state.subagent_scope_repairs,
        "executed_step_provenance": executed_step_provenance,
        "latest_validation_result": loop_state.latest_validation_result,
        "delivery_messages": loop_state.delivery_messages,
        "last_user_visible_respond": loop_state.last_user_visible_respond,
        "last_publishable_synthesis_output": loop_state.last_publishable_synthesis_output,
        "last_capability_synthesis_output": loop_state.last_capability_synthesis_output,
        "resource_wait_attempts": loop_state.resource_wait_attempts,
        "verification_answer_repair_used": loop_state.output_vars.contains_key(
            super::verification_resume::ANSWER_REPAIR_USED
        ),
    });
    snapshot["executed_step_results"] = Value::Array(
        executed_step_results
            .iter()
            .map(|step| {
                json!({
                    "step_id": step.step_id,
                    "skill": step.skill,
                    "status": step.status.as_str(),
                    "output": step.output,
                    "error": step.error,
                    "started_at": step.started_at,
                    "finished_at": step.finished_at,
                })
            })
            .collect(),
    );
    snapshot
}

fn recent_values<T>(values: &[T], limit: usize) -> &[T] {
    &values[values.len().saturating_sub(limit)..]
}

pub(crate) fn restore_checkpoint_resume_state(
    loop_state: &mut LoopState,
    boundary_context: &Value,
) -> AgentCheckpointStage {
    loop_state.checkpoint_action_replay = boundary_context
        .get("checkpoint_action_replay")
        .filter(|value| value.get("schema_version").and_then(Value::as_u64) == Some(1))
        .cloned();
    let Some(resume_state) = boundary_context
        .get("agent_loop_resume_state")
        .filter(|value| value.get("schema_version").and_then(Value::as_u64) == Some(1))
    else {
        return AgentCheckpointStage::Planning;
    };
    let stage = resume_state
        .get("stage")
        .and_then(Value::as_str)
        .and_then(AgentCheckpointStage::from_machine_token)
        .unwrap_or(AgentCheckpointStage::Planning);
    loop_state.subagent_scope_repairs = super::subagent_scope_repair::ScopeRepairState::restore(
        resume_state
            .get("subagent_scope_repairs")
            .unwrap_or(&Value::Null),
        loop_state.conversation_input_revision,
    );
    loop_state.output_vars.insert(
        "agent_loop.resume_stage".to_string(),
        stage.as_str().to_string(),
    );
    if let Some(value) = resume_state.get("source_scope").filter(|v| !v.is_null()) {
        loop_state.source_scope = Some(serde_json::from_value(value.clone()).unwrap_or_default());
    }
    super::capability_discovery::restore_capability_scope_state(
        loop_state,
        string_array(resume_state, "active_capability_scopes"),
        string_array(resume_state, "loaded_capability_skills"),
        string_array(resume_state, "loaded_mcp_capabilities"),
    );
    if let Some(output_contract) = resume_state
        .get("output_contract")
        .filter(|value| !value.is_null())
        .and_then(|value| serde_json::from_value::<crate::IntentOutputContract>(value.clone()).ok())
    {
        loop_state.output_contract = Some(output_contract);
    }
    if loop_state.round_traces.is_empty() {
        if let Some(rounds) = resume_state.get("round_traces").and_then(|value| {
            serde_json::from_value::<Vec<crate::task_journal::TaskJournalRoundTrace>>(value.clone())
                .ok()
        }) {
            loop_state.round_traces = rounds;
        }
    }

    if let Some(last_output) = string_field(resume_state, "last_output") {
        loop_state.last_output = Some(last_output.clone());
        loop_state
            .output_vars
            .insert("last_output".to_string(), last_output);
    }
    extend_unique_strings(
        &mut loop_state.history_compact,
        string_array(resume_state, "history_compact"),
    );
    extend_unique_values(
        &mut loop_state.task_observations,
        value_array(resume_state, "task_observations"),
    );
    extend_unique_values(
        &mut loop_state.task_observations,
        value_array(resume_state, "executed_step_provenance"),
    );
    loop_state.latest_validation_result = resume_state
        .get("latest_validation_result")
        .filter(|value| !value.is_null())
        .cloned();
    extend_unique_strings(
        &mut loop_state.delivery_messages,
        string_array(resume_state, "delivery_messages"),
    );
    loop_state.last_user_visible_respond = string_field(resume_state, "last_user_visible_respond");
    loop_state.last_publishable_synthesis_output =
        string_field(resume_state, "last_publishable_synthesis_output");
    loop_state.last_capability_synthesis_output =
        string_field(resume_state, "last_capability_synthesis_output");
    loop_state.resource_wait_attempts = resume_state
        .get("resource_wait_attempts")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or_default();
    if resume_state
        .get("verification_answer_repair_used")
        .and_then(Value::as_bool)
        == Some(true)
    {
        loop_state.output_vars.insert(
            super::verification_resume::ANSWER_REPAIR_USED.to_string(),
            "true".to_string(),
        );
    }
    if loop_state.executed_step_results.is_empty() {
        loop_state
            .executed_step_results
            .extend(step_results(resume_state, "executed_step_results"));
    }
    stage
}

fn step_results(value: &Value, key: &str) -> Vec<crate::executor::StepExecutionResult> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let status = match item.get("status").and_then(Value::as_str)? {
                "ok" => crate::executor::StepExecutionStatus::Ok,
                "error" => crate::executor::StepExecutionStatus::Error,
                _ => return None,
            };
            Some(crate::executor::StepExecutionResult {
                step_id: item.get("step_id")?.as_str()?.to_string(),
                skill: item.get("skill")?.as_str()?.to_string(),
                status,
                output: optional_string(item, "output"),
                error: optional_string(item, "error"),
                started_at: item.get("started_at").and_then(Value::as_u64).unwrap_or(0),
                finished_at: item.get("finished_at").and_then(Value::as_u64).unwrap_or(0),
            })
        })
        .collect()
}

fn optional_string(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

fn string_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
}

fn string_array(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

fn value_array(value: &Value, key: &str) -> Vec<Value> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .cloned()
        .collect()
}

fn extend_unique_strings(target: &mut Vec<String>, values: Vec<String>) {
    for value in values {
        if !target.iter().any(|existing| existing == &value) {
            target.push(value);
        }
    }
}

fn extend_unique_values(target: &mut Vec<Value>, values: Vec<Value>) {
    for value in values {
        if !target.iter().any(|existing| existing == &value) {
            target.push(value);
        }
    }
}

#[cfg(test)]
#[path = "checkpoint_round_trace_tests.rs"]
mod round_trace_tests;
#[cfg(test)]
#[path = "checkpoint_resume_state_tests.rs"]
mod tests;
