use claw_core::config::MemoryConfig;
use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MemoryRetentionReport {
    pub(crate) deleted_source_rows: usize,
    pub(crate) deleted_long_term_rows: usize,
    pub(crate) deleted_candidate_rows: usize,
    pub(crate) deleted_index_rows: usize,
    pub(crate) storage_pressure_state: String,
    pub(crate) observed_bytes: u64,
}

// Read each range once. Reuse the same bounded ID list for vector tombstones,
// pending embeddings, FTS and index removal within the retention transaction.
fn retire_missing_projections(db: &Connection) -> anyhow::Result<usize> {
    const MISSING: &str = concat!(
        "SELECT i.id FROM memory_retrieval_index i WHERE i.id >= ?2 AND (",
        include_str!("missing_retrieval_source.sql"),
        " OR (i.source_kind = 'preference' AND i.source_ref IS NOT NULL AND NOT EXISTS (
            SELECT 1 FROM user_preferences p
            WHERE p.principal_id = i.principal_id AND p.pref_key = i.source_ref
        ))) ORDER BY i.id LIMIT 512"
    );
    let mut cursor = i64::MIN;
    let mut deleted = 0;
    let mut select = db.prepare(MISSING)?;
    loop {
        let ids = select
            .query_map(
                params![super::MEMORY_FACT_SOURCE_REF_PREFIX, cursor],
                |row| row.get::<_, i64>(0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let Some(&last) = ids.last() else {
            break;
        };
        deleted += super::projection_retirement::remove(
            db,
            "SELECT value FROM json_each(?1)",
            params![serde_json::to_string(&ids)?],
        )?;
        let Some(next) = last.checked_add(1) else {
            break;
        };
        cursor = next;
    }
    // A host without FTS can still maintain the plain index. If FTS exists,
    // propagate write failures so that all affected tables roll back together.
    let has_fts: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='memory_retrieval_index_fts')",
        [], |row|row.get(0),
    )?;
    if has_fts {
        db.execute(
            "DELETE FROM memory_retrieval_index_fts
             WHERE rowid NOT IN (SELECT id FROM memory_retrieval_index)",
            [],
        )?;
    }
    Ok(deleted)
}

pub(crate) fn cleanup_memory_data(
    db: &Connection,
    config: &MemoryConfig,
    now_ts: i64,
) -> anyhow::Result<MemoryRetentionReport> {
    super::jobs::require_memory_job_schema(db)?;
    super::indexing::ensure_retrieval_schema(db)?;
    let transaction =
        rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
    let source_cutoff = crate::retention_policy::cutoff_timestamp(now_ts, config.retention_days);
    let long_term_cutoff =
        crate::retention_policy::cutoff_timestamp(now_ts, config.long_term_retention_days);
    let candidate_cutoff =
        crate::retention_policy::cutoff_timestamp(now_ts, config.raw_candidate_retention_days);

    let mut deleted_source_rows = transaction.execute(
        "DELETE FROM memories
         WHERE COALESCE(created_at_ts, CAST(created_at AS INTEGER)) < ?1",
        [source_cutoff],
    )?;
    deleted_source_rows += transaction.execute(
        "DELETE FROM memories WHERE id IN (
            SELECT id FROM (
                SELECT id, ROW_NUMBER() OVER (
                    PARTITION BY principal_id ORDER BY id DESC
                ) AS principal_rank
                FROM memories
            ) WHERE principal_rank > ?1
         )",
        [config.max_rows.max(1) as i64],
    )?;

    let mut deleted_long_term_rows = transaction.execute(
        "DELETE FROM long_term_memories
         WHERE COALESCE(updated_at_ts, CAST(updated_at AS INTEGER)) < ?1",
        [long_term_cutoff],
    )?;
    deleted_long_term_rows += transaction.execute(
        "DELETE FROM long_term_memories WHERE id IN (
            SELECT id FROM (
                SELECT id, ROW_NUMBER() OVER (
                    PARTITION BY principal_id ORDER BY id DESC
                ) AS principal_rank
                FROM long_term_memories
            ) WHERE principal_rank > ?1
         )",
        [config.long_term_max_rows.max(1) as i64],
    )?;

    let mut deleted_candidate_rows = transaction.execute(
        "DELETE FROM memory_raw_candidates
         WHERE status IN ('rejected', 'expired') OR created_at_ts < ?1",
        [candidate_cutoff],
    )?;
    deleted_candidate_rows += transaction.execute(
        "DELETE FROM memory_raw_candidates WHERE candidate_id IN (
            SELECT candidate_id FROM (
                SELECT candidate_id, ROW_NUMBER() OVER (
                    PARTITION BY principal_id ORDER BY created_at_ts DESC, candidate_id DESC
                ) AS principal_rank
                FROM memory_raw_candidates WHERE status = 'pending'
            ) WHERE principal_rank > ?1
         )",
        [config.raw_candidate_max_rows_per_principal.max(1) as i64],
    )?;

    transaction.execute(include_str!("retire_missing_evidence.sql"), [])?;
    super::facts::expire_due_memory_facts(&transaction, now_ts)?;
    let deleted_index_rows = retire_missing_projections(&transaction)?;

    // Successful commits remove staging immediately. Preserve live retries;
    // closed-job remnants share the existing candidate retention policy.
    transaction.execute(
        "DELETE FROM memory_generation_outputs
        WHERE created_at_ts < ?1 AND EXISTS (
            SELECT 1 FROM memory_jobs WHERE memory_jobs.job_id = memory_generation_outputs.job_id
              AND memory_jobs.status IN ('completed', 'cancelled', 'failed')
        )",
        [candidate_cutoff],
    )?;

    super::vector_store::maintain_orphaned_vectors(&transaction)?;
    refresh_principal_usage(&transaction, config, now_ts)?;
    let (state, observed_bytes) = observe_storage_pressure(&transaction, config, now_ts)?;
    record_retention_ledger(
        &transaction,
        "source_transcript",
        deleted_source_rows,
        "retention_or_principal_row_quota",
        now_ts,
    )?;
    record_retention_ledger(
        &transaction,
        "long_term_summary",
        deleted_long_term_rows,
        "retention_or_principal_row_quota",
        now_ts,
    )?;
    record_retention_ledger(
        &transaction,
        "raw_candidate",
        deleted_candidate_rows,
        "candidate_age_or_principal_row_quota",
        now_ts,
    )?;
    transaction.commit()?;

    Ok(MemoryRetentionReport {
        deleted_source_rows,
        deleted_long_term_rows,
        deleted_candidate_rows,
        deleted_index_rows,
        storage_pressure_state: state,
        observed_bytes,
    })
}

/// Explicit startup observation: no retention deletes or quota-policy repair.
pub(crate) fn initialize_storage_pressure(
    db: &Connection,
    config: &MemoryConfig,
    now_ts: i64,
) -> anyhow::Result<()> {
    super::jobs::require_memory_job_schema(db)?;
    let tx = rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
    super::storage_budget::initialize_schema(&tx)?;
    observe_storage_pressure(&tx, config, now_ts)?;
    tx.commit()?;
    Ok(())
}

fn observe_storage_pressure(
    db: &Connection,
    config: &MemoryConfig,
    now_ts: i64,
) -> anyhow::Result<(String, u64)> {
    anyhow::ensure!(
        !db.is_autocommit(),
        "memory_pressure_observation_requires_transaction"
    );
    let observed_bytes = super::storage_accounting::observed_memory_bytes(db)?;
    let state = pressure_state(observed_bytes, config.storage_soft_limit_bytes.max(1));
    db.execute(
        "INSERT INTO memory_storage_pressure(singleton_id,state,reason_code,observed_bytes,revision,updated_at_ts)
         VALUES (1,?1,?2,?3,1,?4)
         ON CONFLICT(singleton_id) DO UPDATE SET state=excluded.state,
             reason_code=excluded.reason_code,observed_bytes=excluded.observed_bytes,
             revision=memory_storage_pressure.revision+1,updated_at_ts=excluded.updated_at_ts",
        params![state, if state == "normal" { None::<&str> } else { Some("memory_storage_soft_limit") },
            observed_bytes.min(i64::MAX as u64) as i64, now_ts],
    )?;
    super::storage_budget::refresh(db, config)?;
    Ok((state.to_string(), observed_bytes))
}

pub(crate) fn automatic_generation_allowed(
    db: &Connection,
    principal_id: &str,
) -> anyhow::Result<bool> {
    Ok(
        super::capacity::automatic_generation_availability(db, principal_id)?
            == super::capacity::GenerationAvailability::Available,
    )
}

/// Explicit policy initialization only. Operational callers use the update-only
/// refresh below; this constructor is owned by startup/new-identity lifecycle.
pub(crate) fn ensure_principal_quota(
    db: &Connection,
    config: &MemoryConfig,
    principal_id: &str,
    now_ts: i64,
) -> anyhow::Result<()> {
    let (used_rows, used_bytes) = db.query_row(
        "SELECT COUNT(*), COALESCE(SUM(LENGTH(CAST(content AS BLOB))), 0)
         FROM memories WHERE principal_id = ?1",
        [principal_id],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
    )?;
    db.execute(
        "INSERT INTO memory_principal_quotas(
            principal_id, max_rows, max_bytes, max_background_cost_microunits,
            used_rows, used_bytes, used_background_cost_microunits, revision, updated_at_ts
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 1, ?7)
         ON CONFLICT(principal_id) DO UPDATE SET
            used_rows = excluded.used_rows, used_bytes = excluded.used_bytes,
            updated_at_ts = excluded.updated_at_ts",
        params![
            principal_id,
            config.max_rows.max(1) as i64,
            config.principal_max_bytes.min(i64::MAX as u64) as i64,
            config
                .principal_background_cost_microunits
                .min(i64::MAX as u64) as i64,
            used_rows,
            used_bytes,
            now_ts,
        ],
    )?;
    Ok(())
}

pub(crate) fn refresh_existing_principal_usage(
    db: &Connection,
    principal: &str,
    now: i64,
) -> anyhow::Result<()> {
    db.execute(
        "UPDATE memory_principal_quotas SET
            used_rows=(SELECT COUNT(*) FROM memories WHERE principal_id=?1),
            used_bytes=(SELECT COALESCE(SUM(LENGTH(CAST(content AS BLOB))),0) FROM memories WHERE principal_id=?1),
            updated_at_ts=?2 WHERE principal_id=?1",
        params![principal,now],
    )?;
    Ok(())
}

fn refresh_principal_usage(
    db: &Connection,
    _config: &MemoryConfig,
    now_ts: i64,
) -> anyhow::Result<()> {
    db.execute(
        "UPDATE memory_principal_quotas AS q
         SET used_rows=u.source_rows,used_bytes=u.source_bytes,updated_at_ts=?1
         FROM (
            SELECT principal_id,COUNT(*) AS source_rows,COALESCE(SUM(LENGTH(CAST(content AS BLOB))),0) AS source_bytes
            FROM memories WHERE principal_id IS NOT NULL GROUP BY principal_id
         ) u WHERE q.principal_id=u.principal_id",
        [now_ts],
    )?;
    // GROUP BY has no row for an emptied principal. Clear only stale usage;
    // configured policy, revision and already-spent background cost survive.
    db.execute(
        "UPDATE memory_principal_quotas
         SET used_rows = 0, used_bytes = 0, updated_at_ts = ?1
         WHERE (used_rows != 0 OR used_bytes != 0)
           AND NOT EXISTS (
             SELECT 1 FROM memories
             WHERE memories.principal_id = memory_principal_quotas.principal_id
           )",
        [now_ts],
    )?;
    Ok(())
}

pub(crate) fn refresh_storage_pressure(
    db: &Connection,
    config: &MemoryConfig,
    now_ts: i64,
) -> anyhow::Result<(u64, String)> {
    if !db.is_autocommit() {
        let (state, observed) = observe_storage_pressure(db, config, now_ts)?;
        return Ok((observed, state));
    }
    let tx = rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
    let (state, observed) = observe_storage_pressure(&tx, config, now_ts)?;
    tx.commit()?;
    Ok((observed, state))
}

fn pressure_state(observed: u64, soft_limit: u64) -> &'static str {
    let percent = observed.saturating_mul(100) / soft_limit.max(1);
    match percent {
        0..=74 => "normal",
        75..=84 => "derived_cleanup",
        85..=94 => "backfill_paused",
        95..=99 => "automatic_generation_paused",
        _ => "explicit_write_blocked",
    }
}

fn record_retention_ledger(
    db: &Connection,
    object_kind: &str,
    count: usize,
    reason_code: &str,
    now_ts: i64,
) -> anyhow::Result<()> {
    if count == 0 {
        return Ok(());
    }
    let digest = format!(
        "sha256:{:x}",
        Sha256::digest(format!("{object_kind}:{count}:{reason_code}:{now_ts}").as_bytes())
    );
    db.execute(
        "INSERT INTO memory_retention_ledger(
            ledger_id, object_kind, object_count, object_digest, reason_code, created_at_ts
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            format!("memory_retention_{}", uuid::Uuid::new_v4().simple()),
            object_kind,
            count as i64,
            digest,
            reason_code,
            now_ts,
        ],
    )?;
    Ok(())
}

#[cfg(test)]
#[path = "retention_tests.rs"]
mod tests;
