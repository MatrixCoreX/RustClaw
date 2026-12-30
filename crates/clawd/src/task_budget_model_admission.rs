//! Pre-call projection of TaskBudgetPolicy, shared by all model stages and provider attempts.
//! Unknown in-flight usage retains a durable conservative reservation across restart.
use crate::providers::client::{ChatRequestHints, LlmUsageSnapshot, ProviderError};
use crate::{AppState, ClaimedTask};
use rusqlite::{params, TransactionBehavior};
use serde_json::json;
use std::{sync::Arc, time::Instant};
const ERROR: &str = "administrator_token_budget_exhausted";

pub(crate) struct ModelAdmission {
    state: AppState,
    task: ClaimedTask,
    ceiling: u64,
    input_bound: u64,
    output_cap: u64,
    minimum_output: Option<u64>,
    label: String,
    attempts_started: std::sync::atomic::AtomicU64,
}
impl std::fmt::Debug for ModelAdmission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelAdmission")
            .field("ceiling", &self.ceiling)
            .field("input_bound", &self.input_bound)
            .field("output_cap", &self.output_cap)
            .finish()
    }
}
const REQUEST_FRAMING: u64 = 8192;
const DEFAULT_MINIMUM_OUTPUT: u64 = 256;

/// Shared first-turn lower bound. The actual provider request is checked
/// again once the planner, tools and conversation have been serialized.
pub(crate) fn first_turn_reserve(known_input_bytes: u64) -> u64 {
    known_input_bytes
        .saturating_add(REQUEST_FRAMING)
        .saturating_add(DEFAULT_MINIMUM_OUTPUT)
}

#[cfg(test)]
pub(crate) fn prepare(
    state: &AppState,
    task: &ClaimedTask,
    serialized_input: &str,
    label: &str,
    hints: &mut ChatRequestHints,
) -> Result<Arc<ModelAdmission>, String> {
    prepare_bytes(state, task, serialized_input.len(), label, hints)
}

pub(crate) fn prepare_bytes(
    state: &AppState,
    task: &ClaimedTask,
    input_bytes: usize,
    label: &str,
    hints: &mut ChatRequestHints,
) -> Result<Arc<ModelAdmission>, String> {
    let policy = super::load_task_budget_policy(&state.skill_rt.workspace_root);
    let payload: serde_json::Value = serde_json::from_str(&task.payload_json).unwrap_or_default();
    let ceiling = payload
        .pointer("/child_task_contract/budget/max_tokens")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(policy.hard_ceilings.total_tokens)
        .min(policy.hard_ceilings.total_tokens);
    // UTF-8 bytes bound text-token use conservatively; reserve framing/tool wrapper overhead too.
    // This is admission evidence, never fabricated provider usage.
    let input_bound = (input_bytes as u64).saturating_add(REQUEST_FRAMING);
    let stage_cap = policy.model_output.stage_tokens(label);
    let output_cap = hints.max_tokens.unwrap_or(stage_cap).max(1);
    let admission = Arc::new(ModelAdmission {
        state: state.clone(),
        task: task.clone(),
        ceiling,
        input_bound,
        output_cap,
        minimum_output: hints.minimum_output_tokens.map(|tokens| tokens.max(1)),
        label: label.into(),
        attempts_started: std::sync::atomic::AtomicU64::new(0),
    });
    let historical_tokens = observed_own_charge(state, task);
    let db = state
        .core
        .db
        .get()
        .map_err(|_| "task_budget_ledger_unavailable")?;
    // On a warm task this path is read-only, including when another
    // connection currently holds the database write lock.
    let ready = db.prepare_cached("SELECT COUNT(*) FROM sqlite_master WHERE name IN ('task_model_token_reservations','idx_task_model_token_reservations_task','task_model_budget_baselines')")
        .and_then(|mut stmt| stmt.query_row([], |row| row.get::<_, i64>(0)))
        .map_err(|_| "task_budget_ledger_unavailable")? == 3;
    if !ready {
        db.execute_batch("CREATE TABLE IF NOT EXISTS task_model_token_reservations (attempt_id TEXT PRIMARY KEY, task_id TEXT NOT NULL, reserved_tokens INTEGER NOT NULL, status TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS idx_task_model_token_reservations_task ON task_model_token_reservations(task_id);
        CREATE TABLE IF NOT EXISTS task_model_budget_baselines (task_id TEXT PRIMARY KEY, historical_tokens INTEGER NOT NULL, token_ceiling INTEGER NOT NULL);")
        .map_err(|_| "task_budget_ledger_unavailable")?;
    }
    let pinned = db
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM task_model_budget_baselines WHERE task_id=?1)")
        .and_then(|mut stmt| stmt.query_row([&task.task_id], |row| row.get::<_, bool>(0)))
        .map_err(|_| "task_budget_ledger_unavailable")?;
    if !pinned {
        db.execute("INSERT OR IGNORE INTO task_model_budget_baselines(task_id,historical_tokens,token_ceiling) VALUES(?1,?2,?3)",params![task.task_id,historical_tokens,ceiling])
        .map_err(|_| "task_budget_ledger_unavailable")?;
    }
    let available = admission.remaining(&db, historical_tokens)?;
    if admission
        .minimum_output
        .is_some_and(|minimum| minimum > output_cap)
    {
        return Err(json!({
            "schema_version":1,"owner_layer":"model_policy","status":"failed",
            "error_code":"model_output_policy_limit","message_key":"clawd.task.budget_exhausted",
            "reason_code":"recovery_output_cap_exceeds_policy","retryable":false,"provider_called":false,
            "configured_output_tokens":output_cap,"minimum_output_tokens":admission.minimum_output
        }).to_string());
    }
    available
        .checked_sub(input_bound)
        .filter(|n| *n >= admission.minimum_output.unwrap_or(DEFAULT_MINIMUM_OUTPUT))
        .ok_or_else(|| admission.denied(available))?;
    hints.max_tokens = Some(output_cap);
    hints.structured_verification = false;
    if matches!(label, "verifier" | "transcript_review") && hints.reasoning_effort.is_none() {
        hints.structured_verification = true;
        hints.reasoning_effort = Some("low".into());
    }
    Ok(admission)
}
impl ModelAdmission {
    pub(crate) fn attempts_started(&self) -> u64 {
        self.attempts_started
            .load(std::sync::atomic::Ordering::Relaxed)
    }
    fn denied(&self, available: u64) -> String {
        json!({"schema_version":1,"owner_layer":"task_budget","status":"failed","error_code":ERROR,
            "message_key":"clawd.task.budget_exhausted","reason_code":"pre_call_token_reservation_unavailable",
            "retryable":false,"provider_called":false,"remaining_tokens":available,
            "required_token_bound":self.input_bound.saturating_add(self.minimum_output.unwrap_or(DEFAULT_MINIMUM_OUTPUT)),
            "minimum_output_tokens":self.minimum_output,"input_bound_is_conservative":true}).to_string()
    }

    fn remaining(&self, db: &rusqlite::Connection, known_tokens: u64) -> Result<u64, String> {
        let held: u64 = db.query_row("SELECT COALESCE(SUM(reserved_tokens),0) FROM task_model_token_reservations WHERE task_id=?1",[&self.task.task_id],|r|r.get(0)).map_err(|_| "task_budget_ledger_unavailable")?;
        let (baseline,pinned):(u64,u64)=db.query_row("SELECT historical_tokens,token_ceiling FROM task_model_budget_baselines WHERE task_id=?1",[&self.task.task_id],|r|Ok((r.get(0)?,r.get(1)?))).map_err(|_|"task_budget_ledger_unavailable")?;
        let delegated = delegated_tokens(db, &self.task.task_id)?;
        Ok(self.ceiling.min(pinned).saturating_sub(
            known_tokens
                .max(baseline.saturating_add(held))
                .saturating_add(delegated),
        ))
    }
    pub(crate) async fn start_async(
        self: &Arc<Self>,
        hints: &mut ChatRequestHints,
        provider: &str,
        model: &str,
    ) -> Result<Attempt, String> {
        let guard = self.clone();
        let (provider, model) = (provider.to_owned(), model.to_owned());
        let mut attempt_hints = hints.clone();
        let (mut attempt, output) = tokio::task::spawn_blocking(move || {
            let mut attempt = guard.start(&mut attempt_hints, &provider, &model)?;
            attempt.dispatched = false;
            Ok::<_, String>((attempt, attempt_hints.max_tokens))
        })
        .await
        .map_err(|_| "task_budget_ledger_unavailable")??;
        hints.max_tokens = output;
        attempt.dispatched = true;
        Ok(attempt)
    }

    pub(crate) fn start(
        self: &Arc<Self>,
        hints: &mut ChatRequestHints,
        provider: &str,
        model: &str,
    ) -> Result<Attempt, String> {
        let cost = self.state.task_llm_cost_summary(&self.task.task_id);
        let mut db = self
            .state
            .core
            .db
            .get()
            .map_err(|_| "task_budget_ledger_unavailable")?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| "task_budget_ledger_unavailable")?;
        let remaining =
            self.remaining(&tx, cost.input_tokens.saturating_add(cost.output_tokens))?;
        let output = remaining
            .checked_sub(self.input_bound)
            .filter(|n| *n >= self.minimum_output.unwrap_or(DEFAULT_MINIMUM_OUTPUT))
            .ok_or_else(|| self.denied(remaining))?
            .min(self.output_cap);
        hints.max_tokens = Some(output);
        let id = uuid::Uuid::new_v4().to_string();
        tx.execute("INSERT INTO task_model_token_reservations(attempt_id,task_id,reserved_tokens,status) VALUES(?1,?2,?3,'in_flight')",params![id,self.task.task_id,self.input_bound.saturating_add(output)]).map_err(|_| "task_budget_ledger_unavailable")?;
        tx.commit().map_err(|_| "task_budget_ledger_unavailable")?;
        drop(db);
        self.attempts_started
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let attempt = Attempt {
            owner: self.clone(),
            id,
            provider: provider.into(),
            model: model.into(),
            started: Instant::now(),
            finished: false,
            dispatched: true,
        };
        attempt.emit("started", None, None, 0);
        Ok(attempt)
    }
}
pub(crate) struct Attempt {
    owner: Arc<ModelAdmission>,
    id: String,
    provider: String,
    model: String,
    started: Instant,
    finished: bool,
    dispatched: bool,
}
impl Attempt {
    fn emit(&self, status: &str, error: Option<&str>, http_status: Option<u16>, backoff_ms: u64) {
        let record = json!({"schema_version":1,"attempt_id":self.id,"logical_call_index":self.owner.state.task_llm_call_count(&self.owner.task.task_id),
            "prompt_label":self.owner.label,"provider":self.provider,"model":self.model,"status":status,
            "elapsed_ms":self.started.elapsed().as_millis() as u64,"error_category":error,"http_status":http_status,"backoff_ms":backoff_ms});
        tracing::info!(task_id=%self.owner.task.task_id, attempt=%record, "model_provider_attempt");
        let _ = crate::task_event_transport::publish_claimed_event(
            &self.owner.state,
            &self.owner.task,
            "model_provider_attempt",
            record,
        );
    }
    pub(crate) async fn finish_async(
        self,
        usage: Option<&LlmUsageSnapshot>,
        error: Option<&ProviderError>,
        backoff_ms: u64,
        observed_http_status: u16,
    ) {
        let charge = usage.and_then(usage_charge);
        let kind = error.map(ProviderError::observability_kind);
        let status = error
            .and_then(|e| e.http_status)
            .or((observed_http_status > 0).then_some(observed_http_status));
        if tokio::task::spawn_blocking(move || self.settle(charge, kind, status, backoff_ms))
            .await
            .is_err()
        {
            tracing::warn!("model usage settlement worker stopped");
        }
    }

    #[cfg(test)]
    pub(crate) fn finish(
        self,
        usage: Option<&LlmUsageSnapshot>,
        error: Option<&ProviderError>,
        backoff_ms: u64,
        observed_http_status: u16,
    ) {
        self.settle(
            usage.and_then(usage_charge),
            error.map(ProviderError::observability_kind),
            error
                .and_then(|e| e.http_status)
                .or((observed_http_status > 0).then_some(observed_http_status)),
            backoff_ms,
        );
    }

    fn settle(
        mut self,
        charge: Option<u64>,
        kind: Option<&str>,
        status: Option<u16>,
        backoff_ms: u64,
    ) {
        // Successful and failed calls with known usage are accounted by the existing cost ledger.
        // A missing usage record keeps its reservation, including when the request is cancelled.
        if let Ok(db) = self.owner.state.core.db.get() {
            if let Some(charge) = charge {
                let _ = db.execute("UPDATE task_model_token_reservations SET status='usage_known',reserved_tokens=?2 WHERE attempt_id=?1",params![self.id,charge]);
            } else {
                let _ = db.execute("UPDATE task_model_token_reservations SET status='usage_unknown' WHERE attempt_id=?1",[&self.id]);
            }
        }
        self.emit(
            if kind.is_some() {
                "failed"
            } else {
                "completed"
            },
            kind,
            status,
            backoff_ms,
        );
        self.finished = true;
    }
}
impl Drop for Attempt {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        // A cancelled wait for a blocking reservation never reached a provider.
        // Dispatched requests retain their conservative charge across crashes.
        let cleanup = Attempt {
            owner: self.owner.clone(),
            id: self.id.clone(),
            provider: self.provider.clone(),
            model: self.model.clone(),
            started: self.started,
            dispatched: self.dispatched,
            finished: true,
        };
        let work = move || {
            if let Ok(db) = cleanup.owner.state.core.db.get() {
                if cleanup.dispatched {
                    let _ = db.execute("UPDATE task_model_token_reservations SET status='interrupted_usage_unknown' WHERE attempt_id=?1 AND status='in_flight'",[&cleanup.id]);
                } else {
                    let _ = db.execute("DELETE FROM task_model_token_reservations WHERE attempt_id=?1 AND status='in_flight'",[&cleanup.id]);
                }
            }
            cleanup.emit("interrupted", Some("cancelled_or_dropped"), None, 0);
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(work);
        } else {
            work();
        }
    }
}

#[cfg(test)]
#[path = "task_budget_model_admission_tests.rs"]
mod tests;

fn delegated_tokens(db: &rusqlite::Connection, task_id: &str) -> Result<u64, String> {
    use rusqlite::OptionalExtension;
    let exists: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='tasks')",
            [],
            |r| r.get(0),
        )
        .map_err(|_| "task_budget_ledger_unavailable")?;
    if !exists {
        return Ok(0);
    }
    let result: Option<Option<String>> = db
        .query_row(
            "SELECT result_json FROM tasks WHERE task_id=?1",
            [task_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| "task_budget_ledger_unavailable")?;
    let Some(raw) = result.flatten() else {
        return Ok(0);
    };
    let value: serde_json::Value =
        serde_json::from_str(&raw).map_err(|_| "task_budget_checkpoint_invalid")?;
    let Some(slice) = value
        .pointer("/task_checkpoint/boundary_context/task_budget_slice")
        .or_else(|| {
            value.pointer("/final_result_json/task_checkpoint/boundary_context/task_budget_slice")
        })
    else {
        return Ok(0);
    };
    let slice =
        super::TaskBudgetSlice::from_machine_json(slice).ok_or("task_budget_checkpoint_invalid")?;
    Ok(slice
        .allocations
        .iter()
        .filter(|a| !a.settled && a.kind == super::BudgetAllocationKind::ChildTask)
        .fold(slice.delegated_consumed.tokens, |sum, a| {
            sum.saturating_add(a.granted.tokens)
        }))
}
// Preserve raw usage; only normalize the task-budget charge. Cached OpenAI/Gemini input
// is already in prompt_tokens; Anthropic cache read/write fields are additional inputs.
fn usage_charge(usage: &LlmUsageSnapshot) -> Option<u64> {
    let components = usage
        .input_tokens
        .or(usage.prompt_tokens)
        .zip(usage.output_tokens.or(usage.completion_tokens))
        .map(|(input, output)| {
            input
                .saturating_add(output)
                .saturating_add(usage.cache_creation_input_tokens.unwrap_or(0))
                .saturating_add(usage.cache_read_input_tokens.unwrap_or(0))
        });
    components
        .or(usage.total_tokens)
        .map(|sum| sum.max(usage.total_tokens.unwrap_or(0)))
}

/// Conservative charges are budget accounting, separate from provider usage/cost observations.
pub(crate) fn own_charged_tokens(
    db: &rusqlite::Connection,
    task_id: &str,
) -> anyhow::Result<Option<u64>> {
    use rusqlite::OptionalExtension;
    let exists:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='task_model_budget_baselines')",[],|r|r.get(0))?;
    if !exists {
        return Ok(None);
    }
    let own:Option<u64>=db.query_row("SELECT historical_tokens+(SELECT COALESCE(SUM(reserved_tokens),0) FROM task_model_token_reservations WHERE task_id=?1) FROM task_model_budget_baselines WHERE task_id=?1",[task_id],|r|r.get(0)).optional()?;
    Ok(own)
}

pub(crate) fn charged_tokens(
    db: &rusqlite::Connection,
    task_id: &str,
) -> anyhow::Result<Option<u64>> {
    let own = own_charged_tokens(db, task_id)?;
    let delegated = delegated_tokens(db, task_id).map_err(anyhow::Error::msg)?;
    Ok(own.map(|tokens| tokens.saturating_add(delegated)))
}
/// Current own-model charge for the single task-budget slice; raw provider usage stays separate.
pub(crate) fn current_own_charge(state: &AppState, task: &ClaimedTask) -> Result<u64, String> {
    let known = observed_own_charge(state, task);
    let db = state
        .core
        .db
        .get()
        .map_err(|_| "task_budget_ledger_unavailable")?;
    own_charged_tokens(&db, &task.task_id)
        .map_err(|_| "task_budget_ledger_unavailable".to_string())
        .map(|charge| charge.unwrap_or(0).max(known))
}

fn observed_own_charge(state: &AppState, task: &ClaimedTask) -> u64 {
    let cost = state.task_llm_cost_summary(&task.task_id);
    state
        .task_llm_cost_records(&task.task_id)
        .iter()
        .filter_map(|record| record.usage.as_ref().and_then(usage_charge))
        .fold(0u64, u64::saturating_add)
        .max(cost.input_tokens.saturating_add(cost.output_tokens))
}
