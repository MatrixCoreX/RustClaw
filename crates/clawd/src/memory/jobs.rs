use std::{collections::HashSet, time::Duration};

use super::job_failure::{permanent, JobFailure};
use anyhow::anyhow;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tracing::{info, warn};
#[path = "job_recovery.rs"]
pub(crate) mod recovery;
#[path = "job_review.rs"]
pub(crate) mod review;
#[path = "job_sources.rs"]
mod sources;

use super::eligibility::{
    build_turn_eligibility, MemoryEligibilityDisposition, MemorySourceCategory,
};

const MIGRATION_ID: &str = "011_durable_memory_jobs_v1";
const MIGRATION_SQL: &str = include_str!("../../../../migrations/011_durable_memory_jobs.sql");

const GENERATION_CANDIDATE_SQL: &str = "WITH running AS MATERIALIZED (
         SELECT principal_id, COUNT(*) AS active_count FROM memory_jobs
         WHERE status = 'running' GROUP BY principal_id
     )
     SELECT j.job_id, j.principal_id, j.checkpoint_json FROM memory_jobs j
     LEFT JOIN running ON running.principal_id = j.principal_id
     WHERE j.status IN ('queued', 'retry_wait')
       AND j.cancel_requested = 0 AND j.not_before_ts <= ?1
     ORDER BY COALESCE(running.active_count, 0), j.not_before_ts, j.created_at_ts, j.job_id";

#[derive(Debug, Clone, Serialize)]
pub(crate) struct MemoryJobSnapshot {
    pub(crate) job_id: String,
    pub(crate) job_kind: String,
    pub(crate) principal_id: String,
    pub(crate) scope_kind: String,
    pub(crate) scope_ref: String,
    pub(crate) source_task_id: Option<String>,
    pub(crate) source_event_start: Option<i64>,
    pub(crate) source_event_end: Option<i64>,
    pub(crate) source_digest: String,
    pub(crate) settings_revision: i64,
    pub(crate) policy_digest: String,
    pub(crate) provider_name: String,
    pub(crate) provider_type: String,
    pub(crate) model_name: String,
    pub(crate) model_capability_digest: String,
    pub(crate) status: String,
    pub(crate) attempt: i64,
    pub(crate) checkpoint_json: String,
    pub(crate) cancel_requested: bool,
    pub(crate) error_code: Option<String>,
    pub(crate) retryable: bool,
}

pub(crate) fn ensure_memory_job_schema(db: &Connection) -> anyhow::Result<()> {
    super::scope::ensure_memory_scope_schema(db)?;
    if let Some(applied) = migration_digest(db)? {
        anyhow::ensure!(
            applied == migration_manifest_digest(),
            "runtime_schema_migration_digest_mismatch:{MIGRATION_ID}"
        );
    }
    if db.is_autocommit() {
        let tx = db.unchecked_transaction()?;
        apply_migration(&tx)?;
        tx.commit()?;
    } else {
        apply_migration(db)?;
    }
    Ok(())
}

pub(crate) fn require_memory_job_schema(db: &Connection) -> anyhow::Result<()> {
    super::scope::require_memory_scope_schema(db)?;
    super::scope::require_applied_migration(db, MIGRATION_ID, &migration_manifest_digest())?;
    super::job_completion::require_schema(db)
}

fn apply_migration(db: &Connection) -> anyhow::Result<()> {
    db.execute_batch(MIGRATION_SQL)?;
    for (table, columns) in [
        (
            "memory_facts",
            &[
                ("content_digest", "TEXT"),
                ("idempotency_key", "TEXT"),
                ("source_task_id", "TEXT"),
                ("source_event_start", "INTEGER"),
                ("source_event_end", "INTEGER"),
                ("source_refs_json", "TEXT NOT NULL DEFAULT '[]'"),
                ("evidence_refs_json", "TEXT NOT NULL DEFAULT '[]'"),
                ("generation_job_id", "TEXT"),
                ("trust_tier", "TEXT NOT NULL DEFAULT 'legacy_unreviewed'"),
                ("sensitivity", "TEXT NOT NULL DEFAULT 'normal'"),
                ("observed_at_ts", "INTEGER"),
                ("valid_from_ts", "INTEGER"),
                ("valid_to_ts", "INTEGER"),
                ("last_verified_at_ts", "INTEGER"),
                ("last_recalled_at_ts", "INTEGER"),
                ("volatility_class", "TEXT NOT NULL DEFAULT 'stable'"),
                ("source_timezone", "TEXT"),
                ("modified_at_ts", "INTEGER"),
                ("deleted_at_ts", "INTEGER"),
                ("supersedes_memory_id", "TEXT"),
            ][..],
        ),
        (
            "user_preferences",
            &[
                ("content_digest", "TEXT"),
                ("idempotency_key", "TEXT"),
                ("source_task_id", "TEXT"),
                ("source_refs_json", "TEXT NOT NULL DEFAULT '[]'"),
                ("evidence_refs_json", "TEXT NOT NULL DEFAULT '[]'"),
                ("generation_job_id", "TEXT"),
                ("trust_tier", "TEXT NOT NULL DEFAULT 'legacy_unreviewed'"),
                ("sensitivity", "TEXT NOT NULL DEFAULT 'normal'"),
                ("last_verified_at_ts", "INTEGER"),
                ("last_recalled_at_ts", "INTEGER"),
                ("modified_at_ts", "INTEGER"),
                ("deleted_at_ts", "INTEGER"),
                ("supersedes_memory_id", "TEXT"),
            ][..],
        ),
    ] {
        if !table_exists(db, table)? {
            continue;
        }
        for &(column, definition) in columns {
            add_column(db, table, column, definition)?;
        }
    }
    if table_exists(db, "memory_facts")? {
        db.execute_batch(
            "CREATE UNIQUE INDEX IF NOT EXISTS idx_memory_facts_active_idempotency
             ON memory_facts(principal_id, scope_kind, scope_ref, idempotency_key)
             WHERE idempotency_key IS NOT NULL AND status = 'active';
             CREATE INDEX IF NOT EXISTS idx_memory_facts_generation_job
             ON memory_facts(generation_job_id);",
        )?;
    }
    db.execute(
        "INSERT INTO runtime_schema_migrations(migration_id, schema_digest, applied_at)
         VALUES (?1, ?2, ?3) ON CONFLICT(migration_id) DO NOTHING",
        params![MIGRATION_ID, migration_manifest_digest(), crate::now_ts()],
    )?;
    super::job_completion::ensure_schema(db)?;
    Ok(())
}

pub(crate) fn enqueue_turn_memory_jobs(
    state: &crate::AppState,
    task: &crate::ClaimedTask,
    user_source_memory_id: Option<i64>,
    assistant_source_memory_id: Option<i64>,
    force_consolidation: bool,
) -> anyhow::Result<Vec<String>> {
    if !super::settings::can_record_turn(task) {
        return Ok(Vec::new());
    }
    let db = state
        .core
        .db
        .get()
        .map_err(|error| anyhow!("memory_job_db_pool:{error}"))?;
    require_memory_job_schema(&db)?;
    let settings = super::settings::resolve_task_memory_settings(state, task)?
        .ok_or_else(|| permanent("memory_job_settings_unavailable"))?;
    if !settings.generate_memory {
        return Ok(Vec::new());
    }
    super::retention::refresh_existing_principal_usage(
        &db,
        &settings.target_principal_id,
        crate::now_ts_u64() as i64,
    )?;
    if !super::retention::automatic_generation_allowed(&db, &settings.target_principal_id)? {
        return Ok(Vec::new());
    }
    let payload = serde_json::from_str::<Value>(&task.payload_json).unwrap_or(Value::Null);
    let eligibility = build_turn_eligibility(task, &payload, &settings);
    if !eligibility.durable_candidate_allowed {
        return Ok(Vec::new());
    }
    let conversation_id = crate::conversation_state::task_conversation_id(task);
    let (scope_kind, scope_ref) = if let Some(conversation_id) = conversation_id.as_deref() {
        (
            "conversation",
            super::scope::conversation_scope_ref(&settings.target_principal_id, conversation_id)?,
        )
    } else {
        ("principal", settings.target_principal_id.clone())
    };
    let tx = db.unchecked_transaction()?;
    let job_ids = enqueue_prepared_turn_jobs(
        state,
        task,
        &settings,
        &eligibility,
        &scope_kind,
        &scope_ref,
        user_source_memory_id,
        assistant_source_memory_id,
        force_consolidation,
        &tx,
    )?;
    tx.commit()?;
    Ok(job_ids)
}

pub(crate) fn persist_turn_and_enqueue(
    state: &crate::AppState,
    task: &crate::ClaimedTask,
    user_content: &str,
    assistant_content: Option<&str>,
    force_consolidation: bool,
) -> anyhow::Result<Vec<String>> {
    if !super::settings::can_record_turn(task) {
        return Ok(Vec::new());
    }
    let db = state
        .core
        .db
        .get()
        .map_err(|error| anyhow!("memory_job_db_pool:{error}"))?;
    require_memory_job_schema(&db)?;
    let settings = super::settings::resolve_task_memory_settings(state, task)?;
    let tx = db.unchecked_transaction()?;
    let job_ids = persist_turn_and_enqueue_in_connection(
        state,
        &tx,
        task,
        user_content,
        assistant_content,
        force_consolidation,
        settings.as_ref(),
    )?;
    tx.commit()?;
    Ok(job_ids)
}

/// Join a caller-owned terminal-result transaction, so a resumed completion
/// and its memory sources/outbox are committed or retried together.
pub(crate) fn persist_turn_and_enqueue_in_connection(
    state: &crate::AppState,
    tx: &Connection,
    task: &crate::ClaimedTask,
    user_content: &str,
    assistant_content: Option<&str>,
    force_consolidation: bool,
    settings: Option<&super::settings::MemoryEffectiveSettings>,
) -> anyhow::Result<Vec<String>> {
    if !super::settings::can_record_turn(task) {
        return Ok(Vec::new());
    }
    require_memory_job_schema(tx)?;
    let user_source_memory_id = super::insert_memory_with_id_in_connection(
        state,
        &tx,
        task.user_id,
        task.chat_id,
        task.user_key.as_deref(),
        &task.channel,
        task.external_chat_id.as_deref(),
        super::MEMORY_ROLE_USER,
        user_content,
        super::MemoryWriteKind::Default,
    )?;
    let assistant_source_memory_id = match assistant_content {
        Some(content) if !content.trim().is_empty() => super::insert_memory_with_id_in_connection(
            state,
            &tx,
            task.user_id,
            task.chat_id,
            task.user_key.as_deref(),
            &task.channel,
            task.external_chat_id.as_deref(),
            super::MEMORY_ROLE_ASSISTANT,
            content,
            super::MemoryWriteKind::AssistantOutcome,
        )?,
        _ => None,
    };
    let Some(settings) = settings.filter(|settings| settings.generate_memory) else {
        return Ok(Vec::new());
    };
    super::retention::refresh_existing_principal_usage(
        &tx,
        &settings.target_principal_id,
        crate::now_ts_u64() as i64,
    )?;
    if !super::retention::automatic_generation_allowed(&tx, &settings.target_principal_id)? {
        return Ok(Vec::new());
    }
    let payload = serde_json::from_str::<Value>(&task.payload_json).unwrap_or(Value::Null);
    let eligibility = build_turn_eligibility(task, &payload, &settings);
    if !eligibility.durable_candidate_allowed {
        return Ok(Vec::new());
    }
    let conversation_id = crate::conversation_state::task_conversation_id(task);
    let (scope_kind, scope_ref) = if let Some(conversation_id) = conversation_id.as_deref() {
        (
            "conversation",
            super::scope::conversation_scope_ref(&settings.target_principal_id, conversation_id)?,
        )
    } else {
        ("principal", settings.target_principal_id.clone())
    };
    let job_ids = enqueue_prepared_turn_jobs(
        state,
        task,
        &settings,
        &eligibility,
        scope_kind,
        &scope_ref,
        user_source_memory_id,
        assistant_source_memory_id,
        force_consolidation,
        &tx,
    )?;
    Ok(job_ids)
}

fn provider_snapshot(
    provider: Option<std::sync::Arc<crate::LlmProviderRuntime>>,
) -> (String, String, String, String) {
    provider
        .as_ref()
        .map(|provider| {
            let capabilities = provider.model_capabilities();
            let capability_json = json!({
                "native_tools": capabilities.native_tools,
                "parallel_tools": capabilities.parallel_tools,
                "structured_output": capabilities.structured_output,
                "streaming": capabilities.streaming,
                "reasoning": capabilities.reasoning,
                "vision": capabilities.vision,
                "prompt_cache": capabilities.prompt_cache,
            });
            (
                provider.config.name.clone(),
                provider.config.provider_type.clone(),
                provider.config.model.clone(),
                sha256_json(&capability_json),
            )
        })
        .unwrap_or_else(|| {
            (
                "unavailable".to_string(),
                "unavailable".to_string(),
                "unavailable".to_string(),
                sha256_bytes(b"provider-unavailable"),
            )
        })
}

#[allow(clippy::too_many_arguments)]
fn enqueue_prepared_turn_jobs(
    state: &crate::AppState,
    task: &crate::ClaimedTask,
    settings: &super::settings::MemoryEffectiveSettings,
    eligibility: &super::eligibility::MemoryGenerationEligibility,
    scope_kind: &str,
    scope_ref: &str,
    user_source_memory_id: Option<i64>,
    assistant_source_memory_id: Option<i64>,
    force_consolidation: bool,
    tx: &Connection,
) -> anyhow::Result<Vec<String>> {
    let mut source_rows = Vec::new();
    for (sequence, source_memory_id, category, actor_kind) in [
        (
            1_i64,
            user_source_memory_id,
            MemorySourceCategory::UserAuthored,
            "user",
        ),
        (
            2_i64,
            assistant_source_memory_id,
            MemorySourceCategory::AssistantAuthored,
            "assistant",
        ),
    ] {
        let Some(source_memory_id) = source_memory_id else {
            continue;
        };
        let content: Option<String> = tx
            .query_row(
                "SELECT content FROM memories
                 WHERE id = ?1 AND principal_id = ?2",
                params![source_memory_id, settings.target_principal_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(content) = content else {
            continue;
        };
        let disposition = eligibility
            .items
            .iter()
            .find(|item| item.category == category)
            .map(|item| item.disposition)
            .unwrap_or(MemoryEligibilityDisposition::Excluded);
        let digest = sha256_bytes(content.as_bytes());
        let (_, redacted) =
            crate::skill_output_artifact::sensitivity_aware_text_model_view(&content);
        tx.execute(
            "INSERT INTO memory_source_events(
                event_id, source_task_id, source_sequence, source_memory_id, principal_id,
                conversation_scope_ref, source_category, actor_kind, eligibility,
                content_digest, sensitivity, evidence_ref, created_at_ts
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(source_task_id, source_sequence) DO UPDATE SET
                source_memory_id = excluded.source_memory_id,
                content_digest = excluded.content_digest,
                sensitivity = excluded.sensitivity",
            params![
                format!("memory_event_{}", uuid::Uuid::new_v4().simple()),
                task.task_id,
                sequence,
                source_memory_id,
                settings.target_principal_id,
                if scope_kind == "conversation" {
                    Some(scope_ref)
                } else {
                    None
                },
                category.as_str(),
                actor_kind,
                disposition.as_str(),
                digest,
                if redacted {
                    "restricted_redacted"
                } else {
                    "normal"
                },
                format!("task:{}:memory:{source_memory_id}", task.task_id),
                crate::now_ts_u64() as i64,
            ],
        )?;
        source_rows.push((source_memory_id, digest));
    }
    if source_rows.is_empty() {
        return Ok(Vec::new());
    }
    if source_rows.len() < 2 {
        return Ok(Vec::new());
    }
    source_rows.sort_by_key(|(id, _)| *id);
    let source_start = source_rows.first().map(|(id, _)| *id).unwrap_or_default();
    let source_end = source_rows
        .last()
        .map(|(id, _)| *id)
        .unwrap_or(source_start);
    let source_digest = sha256_json(&json!({
        "source_task_id": task.task_id,
        "rows": source_rows,
        "eligibility_digest": eligibility.policy_digest,
    }));
    let eligibility_json = serde_json::to_string(&eligibility)?;
    let now = crate::now_ts_u64() as i64;
    let mut job_ids = Vec::new();
    let mut kinds = Vec::new();
    if state.policy.memory.enable_preference_extraction
        && state.policy.memory.llm_preference_fallback_enabled
    {
        kinds.push("extract");
    }
    if state.policy.memory.long_term_enabled || force_consolidation {
        kinds.push("consolidate");
    }
    for kind in kinds {
        let (provider_name, provider_type, model_name, capability_digest) =
            match provider_snapshot_for_job(state, task, settings, kind) {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    let failure = JobFailure::from_error(&error);
                    warn!(
                        task_id = task.task_id,
                        job_kind = kind,
                        error_code = failure.error_code,
                        "memory_job_enqueue_deferred"
                    );
                    continue;
                }
            };
        let job_id = format!("memory_job_{}", uuid::Uuid::new_v4().simple());
        tx.execute(
            "INSERT INTO memory_jobs(
                job_id, job_kind, principal_id, scope_kind, scope_ref, source_task_id,
                source_event_start, source_event_end, source_digest, eligibility_json,
                settings_revision, policy_digest, provider_name, provider_type, model_name,
                model_capability_digest, status, not_before_ts, checkpoint_json,
                created_at_ts, updated_at_ts
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,
                       ?13, ?14, ?15, ?16, 'queued', ?17, '{}', ?18, ?18)
             ON CONFLICT(job_kind, principal_id, source_task_id, source_event_start,
                         source_event_end, policy_digest) DO NOTHING",
            params![
                job_id,
                kind,
                settings.target_principal_id,
                scope_kind,
                scope_ref,
                task.task_id,
                source_start,
                source_end,
                source_digest,
                eligibility_json,
                settings.revision,
                settings.policy_digest,
                provider_name,
                provider_type,
                model_name,
                capability_digest,
                now + state.policy.memory.background_idle_seconds.max(1) as i64,
                now,
            ],
        )?;
        if tx.changes() > 0 {
            job_ids.push(job_id);
        }
    }
    if !force_consolidation {
        super::generation_review::pair_turn_jobs(tx, &task.task_id)?;
    }
    Ok(job_ids)
}

fn provider_snapshot_for_job(
    state: &crate::AppState,
    task: &crate::ClaimedTask,
    settings: &super::settings::MemoryEffectiveSettings,
    job_kind: &str,
) -> anyhow::Result<(String, String, String, String)> {
    Ok(provider_snapshot(provider_for_job(
        state, task, settings, job_kind,
    )?))
}

fn provider_for_job(
    state: &crate::AppState,
    task: &crate::ClaimedTask,
    settings: &super::settings::MemoryEffectiveSettings,
    job_kind: &str,
) -> anyhow::Result<Option<std::sync::Arc<crate::LlmProviderRuntime>>> {
    let (configured_provider, configured_model) = match job_kind {
        "extract" => (
            state.policy.memory.extract_provider.trim(),
            state.policy.memory.extract_model.trim(),
        ),
        "consolidate" => (
            state.policy.memory.consolidation_provider.trim(),
            state.policy.memory.consolidation_model.trim(),
        ),
        _ => ("", ""),
    };
    if configured_provider.is_empty() && configured_model.is_empty() {
        let provider = state
            .task_llm_providers(task)
            .into_iter()
            .next()
            .ok_or_else(|| permanent("memory_job_provider_unavailable"))?;
        return Ok(Some(provider));
    }
    anyhow::ensure!(
        !configured_provider.is_empty() && !configured_model.is_empty(),
        permanent("memory_job_model_config_incomplete")
    );
    anyhow::ensure!(
        settings.external_context_policy == super::settings::ExternalContextPolicy::Allow,
        permanent("memory_job_independent_provider_consent_required")
    );
    let provider = state
        .core
        .llm_providers
        .iter()
        .find(|runtime| {
            (crate::runtime::llm_vendor_name(runtime) == configured_provider
                || runtime.config.name == configured_provider)
                && runtime.config.model == configured_model
        })
        .cloned()
        .ok_or_else(|| permanent("memory_job_configured_provider_unavailable"))?;
    Ok(Some(provider))
}

pub(crate) fn spawn_memory_job_workers(state: crate::AppState, concurrency: usize) {
    for worker_index in 0..concurrency.max(1) {
        let worker_id = format!("{}:memory:{worker_index}", state.worker.worker_id);
        let worker_state = state.clone();
        crate::worker::runtime_support::spawn_background_loop(
            &state,
            worker_id.clone(),
            Duration::from_millis(750),
            move || {
                let state = worker_state.clone();
                let worker_id = worker_id.clone();
                async move {
                    if !crate::runtime::storage_pressure::background_write_admitted(&state).await {
                        return Ok(false);
                    }
                    run_one_memory_job(&state, &worker_id).await
                }
            },
        );
    }
}

pub(crate) async fn run_one_memory_job(
    state: &crate::AppState,
    worker_id: &str,
) -> anyhow::Result<bool> {
    let settled = super::job_completion::settle_due(state)?;
    let Some(job) = claim_next_job(state, worker_id)? else {
        return Ok(settled);
    };
    let execution =
        crate::runtime::provider_diagnostics::capture(execute_claimed_job(state, &job, worker_id));
    tokio::pin!(execution);
    let heartbeat_seconds = (state.policy.memory.background_lease_seconds.max(15) / 3).clamp(5, 30);
    let result = loop {
        tokio::select! {
            result = &mut execution => break result.0,
            _ = tokio::time::sleep(Duration::from_secs(heartbeat_seconds)) => {
                if let Err(error) = renew_job_lease(state, &job.job_id, worker_id) {
                    break Err(error);
                }
                crate::worker::runtime_support::background_execution_heartbeat();
            }
        }
    };
    match result {
        Ok(()) => complete_job(state, &job.job_id, worker_id)?,
        Err(error) => {
            let failure = JobFailure::from_error(&error);
            warn!(
                job_id = job.job_id,
                error_code = failure.error_code,
                phase = failure.phase,
                retryable = failure.retryable,
                "memory_job_execution_failed"
            );
            fail_or_retry_job(state, &job.job_id, worker_id, job.attempt, &failure)?;
        }
    }
    Ok(true)
}

fn renew_job_lease(state: &crate::AppState, job_id: &str, worker_id: &str) -> anyhow::Result<()> {
    let db = state.core.db.get().map_err(|error| anyhow!(error))?;
    let now = crate::now_ts_u64() as i64;
    let changed = db.execute(
        "UPDATE memory_jobs
         SET lease_expires_at_ts = ?1, updated_at_ts = ?2
         WHERE job_id = ?3 AND status = 'running' AND lease_owner = ?4
           AND cancel_requested = 0",
        params![
            now.saturating_add(state.policy.memory.background_lease_seconds.max(15) as i64),
            now,
            job_id,
            worker_id,
        ],
    )?;
    anyhow::ensure!(changed == 1, "memory_job_heartbeat_lease_lost");
    Ok(())
}

fn claim_next_job(
    state: &crate::AppState,
    worker_id: &str,
) -> anyhow::Result<Option<MemoryJobSnapshot>> {
    let mut db = state
        .core
        .db
        .get()
        .map_err(|error| anyhow!("memory_job_db_pool:{error}"))?;
    let now = crate::now_ts_u64() as i64;
    // Schema setup is a startup invariant. Keep idle polling read-only so
    // multiple workers do not continuously contend for SQLite's writer lock.
    if !memory_job_claim_needs_write(&db, now)? {
        return Ok(None);
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "UPDATE memory_jobs
         SET status = 'retry_wait', lease_owner = NULL, lease_expires_at_ts = NULL,
             not_before_ts = ?1, error_code = 'lease_expired', retryable = 1,
             updated_at_ts = ?1
         WHERE status = 'running' AND lease_expires_at_ts IS NOT NULL
           AND lease_expires_at_ts <= ?1 AND cancel_requested = 0",
        [now],
    )?;
    super::job_completion::finalize_cancelled(&tx, now)?;
    // Preflight is only an optimization. Recheck after acquiring the writer
    // transaction so a policy update committed during the wait takes effect.
    let job_id = next_admitted_job(&tx, now)?;
    let Some(job_id) = job_id else {
        tx.commit()?;
        return Ok(None);
    };
    let changed = tx.execute(
        "UPDATE memory_jobs
         SET status = 'running', lease_owner = ?2, lease_expires_at_ts = ?3,
             attempt = attempt + 1, error_code = NULL, retryable = 0,
             updated_at_ts = ?1
         WHERE job_id = ?4 AND status IN ('queued', 'retry_wait')
           AND cancel_requested = 0",
        params![
            now,
            worker_id,
            now + state.policy.memory.background_lease_seconds.max(15) as i64,
            job_id
        ],
    )?;
    if changed == 0 {
        tx.commit()?;
        return Ok(None);
    }
    let snapshot = load_job(&tx, &job_id)?.ok_or_else(|| anyhow!("memory_job_claim_lost"))?;
    tx.commit()?;
    Ok(Some(snapshot))
}

fn memory_job_claim_needs_write(db: &Connection, now: i64) -> anyhow::Result<bool> {
    let maintenance: bool = db.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM memory_jobs
            WHERE (status = 'running' AND lease_expires_at_ts IS NOT NULL
                   AND lease_expires_at_ts <= ?1)
               OR (cancel_requested = 1 AND status IN ('queued', 'retry_wait'))
         )",
        [now],
        |row| row.get(0),
    )?;
    Ok(maintenance || next_admitted_job(db, now)?.is_some())
}

fn next_admitted_job(db: &Connection, now: i64) -> anyhow::Result<Option<String>> {
    use super::capacity::{
        principal_generation_availability, GenerationAvailability, StoragePressure,
    };
    let storage_available =
        StoragePressure::load(db)?.generation_availability() == GenerationAvailability::Available;
    let mut statement = db.prepare(GENERATION_CANDIDATE_SQL)?;
    let candidates = statement.query_map([now], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    // This cache belongs only to this read/transaction, never to another poll.
    // Older blocked jobs must not hide another principal's eligible work.
    let mut blocked = HashSet::new();
    for candidate in candidates {
        let (job_id, principal_id, checkpoint) = candidate?;
        // Finalizing an already committed result is maintenance, not a new
        // generation request. Capacity cannot force it to replay the provider.
        if super::job_completion::phase(&checkpoint) == super::job_completion::JobPhase::Committed {
            return Ok(Some(job_id));
        }
        if matches!(
            super::job_completion::phase(&checkpoint),
            super::job_completion::JobPhase::Unstarted
                | super::job_completion::JobPhase::SourceVerified
                | super::job_completion::JobPhase::ResourceWait
        ) && super::generation_review::waiting_for_extraction(db, &job_id)?
        {
            continue;
        }
        if !storage_available || blocked.contains(&principal_id) {
            continue;
        }
        if principal_generation_availability(db, &principal_id)?
            == GenerationAvailability::Available
        {
            return Ok(Some(job_id));
        }
        blocked.insert(principal_id);
    }
    Ok(None)
}

fn validate_pinned_model(
    state: &crate::AppState,
    task: &crate::ClaimedTask,
    job: &MemoryJobSnapshot,
) -> anyhow::Result<()> {
    let selected_provider = state
        .task_llm_providers(task)
        .into_iter()
        .next()
        .ok_or_else(|| permanent("memory_job_provider_unavailable"))?;
    let (_, _, selected_model, selected_capability_digest) =
        provider_snapshot(Some(selected_provider.clone()));
    anyhow::ensure!(
        selected_provider.config.name == job.provider_name
            && selected_provider.config.provider_type == job.provider_type
            && selected_model == job.model_name
            && selected_capability_digest == job.model_capability_digest,
        permanent("memory_job_model_snapshot_mismatch")
    );
    Ok(())
}

async fn execute_claimed_job(
    state: &crate::AppState,
    job: &MemoryJobSnapshot,
    worker_id: &str,
) -> anyhow::Result<()> {
    use super::job_completion::{GenerationLease, JobPhase};
    let phase = super::job_completion::phase(&job.checkpoint_json);
    match phase {
        JobPhase::Committed => return Ok(()),
        JobPhase::ProviderStarted => anyhow::bail!("memory_job_provider_result_unknown"),
        JobPhase::Invalid => anyhow::bail!("memory_job_checkpoint_invalid"),
        _ => {}
    }
    let lease = GenerationLease {
        job_id: &job.job_id,
        worker_id,
        principal_id: &job.principal_id,
    };
    if job.cancel_requested {
        return Err(permanent("memory_job_cancelled"));
    }
    let task = load_source_task(state, job)?;
    let current = super::settings::resolve_task_memory_settings(state, &task)?
        .ok_or_else(|| permanent("memory_job_settings_unavailable"))?;
    anyhow::ensure!(
        current.generate_memory,
        permanent("memory_job_generation_revoked")
    );
    anyhow::ensure!(
        current.revision == job.settings_revision && current.policy_digest == job.policy_digest,
        permanent("memory_job_settings_snapshot_changed")
    );
    validate_pinned_model(state, &task, job)?;
    // Compare the current source-task choice before applying the execution pin.
    // Otherwise the pin itself could conceal a changed default/background model.
    let mut source_task = task.clone();
    source_task.payload_json = state.core.db.get()?.query_row(
        "SELECT payload_json FROM tasks WHERE task_id=?1 AND principal_id=?2",
        params![task.task_id, job.principal_id],
        |row| row.get(0),
    )?;
    let selected_provider = provider_for_job(state, &source_task, &current, &job.job_kind)?
        .ok_or_else(|| permanent("memory_job_provider_unavailable"))?;
    let (selected_name, selected_protocol, selected_model, selected_capability_digest) =
        provider_snapshot(Some(selected_provider.clone()));
    anyhow::ensure!(
        selected_name == job.provider_name
            && selected_protocol == job.provider_type
            && selected_model == job.model_name
            && selected_capability_digest == job.model_capability_digest,
        permanent("memory_job_model_snapshot_mismatch")
    );
    let generation = super::generation_response::GenerationCall {
        lease,
        provider: selected_provider,
    };
    let db = state
        .core
        .db
        .get()
        .map_err(|error| anyhow!("memory_job_db_pool:{error}"))?;
    let cancelled: bool = db.query_row(
        "SELECT cancel_requested != 0 FROM memory_jobs WHERE job_id = ?1",
        [&job.job_id],
        |row| row.get(0),
    )?;
    anyhow::ensure!(!cancelled, permanent("memory_job_cancelled"));
    let source_start = job
        .source_event_start
        .ok_or_else(|| permanent("memory_job_source_range_missing"))?;
    let source_end = job
        .source_event_end
        .ok_or_else(|| permanent("memory_job_source_range_missing"))?;
    if matches!(
        phase,
        JobPhase::Unstarted | JobPhase::SourceVerified | JobPhase::ResourceWait
    ) {
        let changed = db.execute(
            "UPDATE memory_jobs
         SET checkpoint_json = json_patch(checkpoint_json, ?2), progress_current = 1, progress_total = 2,
             updated_at_ts = ?3
         WHERE job_id = ?1 AND status = 'running' AND lease_owner = ?4
           AND principal_id = ?5 AND cancel_requested = 0",
            params![
                job.job_id,
                json!({
                    "schema_version": 1,
                    "phase": "source_range_verified",
                    "source_event_start": source_start,
                    "source_event_end": source_end,
                    "source_digest": job.source_digest,
                })
                .to_string(),
                crate::now_ts_u64() as i64,
                worker_id,
                job.principal_id,
            ],
        )?;
        anyhow::ensure!(changed == 1, "memory_job_source_checkpoint_lease_lost");
    }
    drop(db);
    match job.job_kind.as_str() {
        "extract" => {
            let content = load_user_source_bundle(state, job)?;
            if !content.trim().is_empty() {
                super::intent_generation::extract_for_job(state, &task, &content, &generation)
                    .await?;
            }
        }
        "consolidate" => {
            let reusable =
                matches!(
                    phase,
                    JobPhase::Unstarted | JobPhase::SourceVerified | JobPhase::ResourceWait
                ) && super::generation_review::try_reuse_summary(state, &task, job, lease)?;
            if reusable {
                info!(
                    job_id = job.job_id,
                    reason_code = "memory_summary_unchanged_after_review",
                    "memory_summary_reused"
                );
                return Ok(());
            } else {
                super::service::maybe_refresh_long_term_summary_for_range(
                    state,
                    &task,
                    true,
                    Some((source_start, source_end)),
                    Some(&generation),
                )
                .await?;
            }
        }
        _ => return Err(permanent("memory_job_kind_not_implemented")),
    }
    let db = state
        .core
        .db
        .get()
        .map_err(|error| anyhow!("memory_job_db_pool:{error}"))?;
    let tx = db.unchecked_transaction()?;
    super::job_completion::mark_committed(&tx, lease)?;
    tx.commit()?;
    Ok(())
}

fn load_user_source_bundle(
    state: &crate::AppState,
    job: &MemoryJobSnapshot,
) -> anyhow::Result<String> {
    let db = state
        .core
        .db
        .get()
        .map_err(|error| anyhow!("memory_job_db_pool:{error}"))?;
    let mut stmt = db.prepare(
        "SELECT m.content
         FROM memory_source_events e
         JOIN memories m ON m.id = e.source_memory_id
         WHERE e.source_task_id = ?1 AND e.principal_id = ?2
           AND e.source_category = 'user_authored' AND e.eligibility = 'candidate'
           AND m.id BETWEEN ?3 AND ?4
         ORDER BY e.source_sequence",
    )?;
    let rows = stmt.query_map(
        params![
            job.source_task_id,
            job.principal_id,
            job.source_event_start,
            job.source_event_end
        ],
        |row| row.get::<_, String>(0),
    )?;
    let mut out = Vec::new();
    for row in rows {
        let (safe, _) = crate::skill_output_artifact::sensitivity_aware_text_model_view(&row?);
        out.push(safe);
    }
    Ok(out.join("\n"))
}

fn load_source_task(
    state: &crate::AppState,
    job: &MemoryJobSnapshot,
) -> anyhow::Result<crate::ClaimedTask> {
    let source_task_id = job
        .source_task_id
        .as_deref()
        .ok_or_else(|| permanent("memory_job_source_task_missing"))?;
    let db = state
        .core
        .db
        .get()
        .map_err(|error| anyhow!("memory_job_db_pool:{error}"))?;
    db.query_row(
        "SELECT task_id, user_id, chat_id, user_key, channel, external_user_id,
                external_chat_id, kind, payload_json, principal_id
         FROM tasks WHERE task_id = ?1",
        [source_task_id],
        |row| {
            let principal_id = row.get::<_, Option<String>>(9)?;
            let mut task = crate::ClaimedTask {
                claim_attempt: 0,
                task_id: row.get(0)?,
                user_id: row.get(1)?,
                chat_id: row.get(2)?,
                user_key: row.get(3)?,
                channel: row.get(4)?,
                external_user_id: row.get(5)?,
                external_chat_id: row.get(6)?,
                kind: row.get(7)?,
                payload_json: row.get(8)?,
            };
            let mut payload =
                serde_json::from_str::<Value>(&task.payload_json).unwrap_or_else(|_| json!({}));
            if let Some(object) = payload
                .as_object_mut()
                .filter(|_| !job.provider_type.is_empty() && !job.model_name.is_empty())
            {
                object.insert(
                    "_agent_model_selection".to_string(),
                    json!({
                        "schema_version": 1,
                        "provider": claw_core::llm_provider_descriptors::credential_vendor_name(&job.provider_name)
                            .unwrap_or(&job.provider_name),
                        "model": job.model_name,
                        "authority": "server_validated_model_catalog",
                    }),
                );
            }
            task.payload_json = payload.to_string();
            Ok((task, principal_id))
        },
    )
    .optional()?
    .ok_or_else(|| permanent("memory_job_source_task_unavailable"))
    .and_then(|(task, principal_id)| {
        anyhow::ensure!(
            principal_id.as_deref() == Some(job.principal_id.as_str()),
            permanent("memory_job_source_principal_mismatch")
        );
        Ok(task)
    })
}

fn complete_job(state: &crate::AppState, job_id: &str, worker_id: &str) -> anyhow::Result<()> {
    super::job_completion::complete(state, job_id, worker_id)
}

fn fail_or_retry_job(
    state: &crate::AppState,
    job_id: &str,
    worker_id: &str,
    attempt: i64,
    failure: &JobFailure,
) -> anyhow::Result<()> {
    let db = state.core.db.get().map_err(|error| anyhow!(error))?;
    let now = crate::now_ts_u64() as i64;
    let checkpoint: String = db.query_row(
        "SELECT checkpoint_json FROM memory_jobs
        WHERE job_id = ?1 AND status = 'running' AND lease_owner = ?2",
        params![job_id, worker_id],
        |row| row.get(0),
    )?;
    let phase = super::job_completion::phase(&checkpoint);
    if phase == super::job_completion::JobPhase::Committed {
        drop(db);
        return complete_job(state, job_id, worker_id);
    }
    let phase_failure = match phase {
        super::job_completion::JobPhase::ProviderStarted if failure.rejected_provider_response => {
            None
        }
        super::job_completion::JobPhase::ProviderStarted => Some(JobFailure::new(
            "memory_job_provider_result_unknown",
            false,
            "provider_result",
        )),
        super::job_completion::JobPhase::Invalid => Some(JobFailure::new(
            "memory_job_checkpoint_invalid",
            false,
            "checkpoint",
        )),
        super::job_completion::JobPhase::ResourceWait => Some(JobFailure::new(
            "memory_job_resource_wait",
            true,
            "resource_admission",
        )),
        // The provider response is durable. A rolled-back canonical write can
        // retry from those exact bytes, while preflight/schema/storage failures
        // retain their terminal classification and never repeat a provider call.
        super::job_completion::JobPhase::ResponsePersisted
            if matches!(
                failure.error_code.as_str(),
                "memory_job_database_busy"
                    | "memory_job_database_failed"
                    | "memory_job_internal_failure"
            ) =>
        {
            let mut resumable = failure.clone();
            resumable.retryable = true;
            Some(resumable)
        }
        _ => None,
    };
    let failure = phase_failure.as_ref().unwrap_or(failure);
    let retryable = failure.retryable
        && (phase == super::job_completion::JobPhase::ResourceWait
            || attempt < state.policy.memory.background_max_attempts.max(1) as i64);
    let backoff = 2_i64.saturating_pow(attempt.clamp(1, 8) as u32).min(300);
    let changed = db.execute(
        "UPDATE memory_jobs
         SET status = CASE WHEN cancel_requested = 1 THEN 'cancelled'
                           WHEN ?1 != 0 THEN 'retry_wait' ELSE 'failed' END,
             lease_owner = NULL, lease_expires_at_ts = NULL,
             not_before_ts = ?2, error_code = ?3, retryable = ?1,
             checkpoint_json = json_set(checkpoint_json, '$.failure', json(?7)),
             updated_at_ts = ?4,
             attempt = CASE WHEN ?8 THEN MAX(attempt - 1, 0) ELSE attempt END,
             finished_at_ts = CASE WHEN cancel_requested = 1 OR ?1 = 0 THEN ?4 ELSE NULL END
         WHERE job_id = ?5 AND status = 'running' AND lease_owner = ?6",
        params![
            if retryable { 1 } else { 0 },
            now + backoff,
            failure.error_code,
            now,
            job_id,
            worker_id,
            serde_json::to_string(failure)?,
            phase == super::job_completion::JobPhase::ResourceWait,
        ],
    )?;
    anyhow::ensure!(changed == 1, "memory_job_failure_lease_lost");
    Ok(())
}

pub(crate) fn request_cancel_for_scope(
    db: &Connection,
    principal_id: &str,
    scope_ref: Option<&str>,
) -> anyhow::Result<usize> {
    let now = crate::now_ts_u64() as i64;
    let changed = if let Some(scope_ref) = scope_ref {
        db.execute(
            "UPDATE memory_jobs SET cancel_requested = 1, updated_at_ts = ?3
             WHERE principal_id = ?1 AND scope_ref = ?2
               AND status IN ('queued', 'retry_wait', 'running')",
            params![principal_id, scope_ref, now],
        )?
    } else {
        db.execute(
            "UPDATE memory_jobs SET cancel_requested = 1, updated_at_ts = ?2
             WHERE principal_id = ?1 AND status IN ('queued', 'retry_wait', 'running')",
            params![principal_id, now],
        )?
    };
    db.execute(
        "DELETE FROM memory_generation_outputs WHERE principal_id = ?1
        AND job_id IN (SELECT job_id FROM memory_jobs
            WHERE principal_id = ?1 AND (?2 IS NULL OR scope_ref = ?2))",
        params![principal_id, scope_ref],
    )?;
    Ok(changed)
}

pub(crate) fn reconcile_missing_turn_jobs(state: &crate::AppState) -> anyhow::Result<usize> {
    let db = state.core.db.get().map_err(|error| anyhow!(error))?;
    require_memory_job_schema(&db)?;
    let task_ids = missing_turn_task_ids(&db)?;
    drop(db);
    let mut repaired = 0usize;
    for task_id in task_ids {
        let db = state.core.db.get().map_err(|error| anyhow!(error))?;
        let job = MemoryJobSnapshot {
            job_id: String::new(),
            job_kind: String::new(),
            principal_id: db.query_row(
                "SELECT principal_id FROM tasks WHERE task_id = ?1",
                [&task_id],
                |row| row.get::<_, String>(0),
            )?,
            scope_kind: String::new(),
            scope_ref: String::new(),
            source_task_id: Some(task_id.clone()),
            source_event_start: None,
            source_event_end: None,
            source_digest: String::new(),
            settings_revision: 0,
            policy_digest: String::new(),
            provider_name: String::new(),
            provider_type: String::new(),
            model_name: String::new(),
            model_capability_digest: String::new(),
            status: String::new(),
            attempt: 0,
            checkpoint_json: String::new(),
            cancel_requested: false,
            error_code: None,
            retryable: false,
        };
        drop(db);
        let task = load_source_task(state, &job)?;
        let mut db = state.core.db.get().map_err(|error| anyhow!(error))?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let ids = sources::verified_ids(&tx, &task, &job.principal_id)?;
        if ids.is_none() {
            tx.execute(
                "INSERT OR IGNORE INTO memory_turn_evidence_deferrals
                 SELECT task_id,principal_id,chat_id,CAST(updated_at AS INTEGER),?3 FROM tasks
                 WHERE task_id=?1 AND principal_id=?2 AND status='succeeded'",
                params![
                    task.task_id,
                    job.principal_id,
                    "memory_job_source_binding_unverified"
                ],
            )?;
        }
        tx.commit()?;
        drop(db);
        let Some((user, assistant)) = ids else {
            warn!(
                task_id = task.task_id,
                error_code = "memory_job_source_binding_unverified",
                "memory_job_reconciliation_deferred"
            );
            continue;
        };
        if !enqueue_turn_memory_jobs(state, &task, Some(user), Some(assistant), false)?.is_empty() {
            repaired += 1;
        }
    }
    let db = state.core.db.get().map_err(|error| anyhow!(error))?;
    classify_unpaired(&db)?;
    Ok(repaired)
}

// Diagnose a bounded set without matching a different conversation or copying its text.
// Source-change triggers discard stale diagnoses and allow a fresh verified pairing.
fn classify_unpaired(db: &Connection) -> anyhow::Result<()> {
    db.execute("UPDATE memory_turn_evidence_deferrals AS d SET reason_code=(
        SELECT CASE WHEN count(*)=0 THEN 'memory_pair_missing_both'
            WHEN count(*) FILTER (WHERE m.role='user')=0 THEN 'memory_pair_missing_user'
            WHEN count(*) FILTER (WHERE m.role='assistant')=0 THEN 'memory_pair_missing_assistant'
            ELSE 'memory_pair_not_unique_or_mismatch' END
        FROM tasks t JOIN memories m ON m.principal_id=t.principal_id AND m.chat_id=t.chat_id AND m.user_key=t.user_key
        WHERE t.task_id=d.task_id AND t.principal_id=d.principal_id AND t.chat_id=d.chat_id
          AND m.role IN ('user','assistant') AND m.created_at_ts BETWEEN d.finished_at-5 AND d.finished_at+5)
        WHERE task_id IN (SELECT task_id FROM memory_turn_evidence_deferrals
          WHERE reason_code='memory_job_source_binding_unverified' ORDER BY task_id LIMIT 100)",[])?;
    Ok(())
}

fn missing_turn_task_ids(db: &Connection) -> anyhow::Result<Vec<String>> {
    db.execute_batch(include_str!("missing_turn_evidence.sql"))?;
    classify_unpaired(db)?;
    let mut stmt = db.prepare(
        "SELECT DISTINCT t.task_id
         FROM tasks t
         JOIN memories m ON m.principal_id = t.principal_id AND m.chat_id = t.chat_id
         WHERE t.status = 'succeeded' AND t.kind = 'ask'
           AND CASE WHEN json_valid(t.payload_json) THEN
               json_type(t.payload_json)='object'
               AND json_extract(t.payload_json,'$.memory_mode') IS NOT 'isolated'
               AND json_extract(t.payload_json,'$.task_role') IS NOT 'subagent_child'
             ELSE 0 END
           AND NOT EXISTS (SELECT 1 FROM memory_turn_evidence_deferrals d WHERE d.task_id=t.task_id)
           AND m.created_at_ts >= COALESCE(CAST(t.updated_at AS INTEGER), 0) - 5
           AND m.created_at_ts <= COALESCE(CAST(t.updated_at AS INTEGER), 0) + 5
           AND NOT EXISTS (
             SELECT 1 FROM memory_jobs j WHERE j.source_task_id = t.task_id
           )
         ORDER BY CAST(t.updated_at AS INTEGER) DESC, t.task_id DESC LIMIT 100",
    )?;
    let task_ids = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(task_ids)
}

fn load_job(db: &Connection, job_id: &str) -> anyhow::Result<Option<MemoryJobSnapshot>> {
    db.query_row(
        "SELECT job_id, job_kind, principal_id, scope_kind, scope_ref, source_task_id,
                source_event_start, source_event_end, source_digest, settings_revision,
                policy_digest, provider_name, provider_type, model_name,
                model_capability_digest, status, attempt, checkpoint_json, cancel_requested, error_code, retryable
         FROM memory_jobs WHERE job_id = ?1",
        [job_id],
        |row| {
            Ok(MemoryJobSnapshot {
                job_id: row.get(0)?,
                job_kind: row.get(1)?,
                principal_id: row.get(2)?,
                scope_kind: row.get(3)?,
                scope_ref: row.get(4)?,
                source_task_id: row.get(5)?,
                source_event_start: row.get(6)?,
                source_event_end: row.get(7)?,
                source_digest: row.get(8)?,
                settings_revision: row.get(9)?,
                policy_digest: row.get(10)?,
                provider_name: row.get(11)?,
                provider_type: row.get(12)?,
                model_name: row.get(13)?,
                model_capability_digest: row.get(14)?,
                status: row.get(15)?,
                attempt: row.get(16)?,
                checkpoint_json: row.get(17)?,
                cancel_requested: row.get::<_, i64>(18)? != 0,
                error_code: row.get(19)?,
                retryable: row.get(20)?,
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

fn add_column(db: &Connection, table: &str, column: &str, definition: &str) -> anyhow::Result<()> {
    if !column_exists(db, table, column)? {
        db.execute_batch(&format!(
            "ALTER TABLE {table} ADD COLUMN {column} {definition}"
        ))?;
    }
    Ok(())
}

fn table_exists(db: &Connection, table: &str) -> anyhow::Result<bool> {
    db.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [table],
        |_| Ok(true),
    )
    .optional()
    .map(|value| value.unwrap_or(false))
    .map_err(Into::into)
}

fn column_exists(db: &Connection, table: &str, column: &str) -> anyhow::Result<bool> {
    let mut stmt = db.prepare(&format!("PRAGMA table_info({table})"))?;
    let columns = stmt.query_map([], |row| row.get::<_, String>(1))?;
    for current in columns {
        if current?.eq_ignore_ascii_case(column) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn migration_digest(db: &Connection) -> anyhow::Result<Option<String>> {
    db.query_row(
        "SELECT schema_digest FROM runtime_schema_migrations WHERE migration_id = ?1",
        [MIGRATION_ID],
        |row| row.get(0),
    )
    .optional()
    .map_err(Into::into)
}

fn migration_manifest_digest() -> String {
    sha256_bytes(MIGRATION_SQL.as_bytes())
}

fn sha256_json(value: &Value) -> String {
    sha256_bytes(&serde_json::to_vec(value).unwrap_or_default())
}

fn sha256_bytes(value: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(value))
}

#[cfg(test)]
#[path = "jobs_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "jobs_capacity_tests.rs"]
mod capacity_tests;

#[cfg(test)]
#[path = "jobs_completion_tests.rs"]
mod completion_tests;

#[cfg(test)]
#[path = "jobs_capacity_race_tests.rs"]
mod capacity_race_tests;

#[cfg(test)]
#[path = "completion_execution_tests.rs"]
mod completion_execution_tests;

#[cfg(test)]
#[path = "completion_provider_selection_tests.rs"]
mod provider_selection_tests;

#[cfg(test)]
#[path = "jobs_claim_work_tests.rs"]
mod claim_work_tests;
