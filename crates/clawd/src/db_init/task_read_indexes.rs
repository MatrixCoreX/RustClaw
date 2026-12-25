//! Host indexes for task-history reads. A candidate marker is not proof
//! that a result contains a transcript.
use rusqlite::Connection;

pub(crate) const TASK_UPDATED_AT: &str =
    "CAST(COALESCE(NULLIF(updated_at, ''), created_at) AS INTEGER)";
pub(crate) const TRANSCRIPT_ENTRYPOINT: &str = "aipp_attachment_transcript_v1";
pub(crate) const AGENT_TRANSCRIPT_CANDIDATE: &str = "(status = 'succeeded' AND (
    instr(result_json, 'transcript-review:') > 0 OR
    instr(result_json, 'transcript-fallback:') > 0 OR
    instr(result_json, 'transcription_delivery') > 0))";

pub(crate) fn transcript_candidate_filter() -> String {
    format!(
        "kind = 'ask' AND ((CASE WHEN channel = 'ui' AND json_valid(payload_json) THEN
            json_extract(payload_json, '$.entrypoint') = '{TRANSCRIPT_ENTRYPOINT}'
            ELSE 0 END) OR {AGENT_TRANSCRIPT_CANDIDATE})"
    )
}

// The idle delivery loop must never decode already settled results. Keep this
// predicate identical in the partial index and reader, even for legacy rows.
const CANCEL_PENDING: &str = "status = 'canceled' AND
    CASE WHEN json_valid(result_json) THEN json_extract(result_json, '$.task_lifecycle.state')
    END = 'cancel_requested'";

pub(crate) fn pending_cancellations() -> String {
    format!(
        "SELECT task_id FROM tasks WHERE {CANCEL_PENDING} ORDER BY updated_at, task_id LIMIT ?1"
    )
}

pub(crate) fn ensure_review_schema(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS task_delivery_reviews(
        principal_id TEXT NOT NULL, task_id TEXT NOT NULL, channel TEXT NOT NULL,
        delivery_ts INTEGER NOT NULL, failure_code TEXT NOT NULL, delivery_state TEXT NOT NULL,
        PRIMARY KEY(principal_id,task_id)
    ) WITHOUT ROWID;",
    )
}

pub(crate) fn ensure_schema(db: &Connection) -> rusqlite::Result<()> {
    ensure_review_schema(db)?;
    let transcript_filter = transcript_candidate_filter();
    db.execute_batch(&format!(
        "CREATE INDEX IF NOT EXISTS idx_tasks_observability_updated
           ON tasks({TASK_UPDATED_AT});
         CREATE INDEX IF NOT EXISTS idx_tasks_operations_recent
           ON tasks(CAST(created_at AS INTEGER) DESC, task_id DESC);
         CREATE INDEX IF NOT EXISTS idx_tasks_conversation_page
           ON tasks(principal_id, CAST(COALESCE(NULLIF(created_at, ''), '0') AS INTEGER) DESC, task_id DESC)
           WHERE kind = 'ask';
         CREATE INDEX IF NOT EXISTS idx_tasks_transcript_history
           ON tasks(principal_id) WHERE {transcript_filter};
         CREATE INDEX IF NOT EXISTS idx_tasks_cancel_pending
           ON tasks(status, updated_at, task_id) WHERE {CANCEL_PENDING};"
    ))
}

#[cfg(test)]
#[path = "task_read_indexes_tests.rs"]
mod tests;
