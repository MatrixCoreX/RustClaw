use rusqlite::Transaction;

#[derive(Debug, thiserror::Error)]
#[error("task_queue_full")]
pub(crate) struct TaskQueueFull;

/// Count capacity under the same immediate transaction that inserts the tasks.
pub(crate) fn require_queue_slots(
    tx: &Transaction<'_>,
    limit: usize,
    slots: usize,
) -> anyhow::Result<()> {
    let queued: usize = tx.query_row(
        "SELECT count(*) FROM tasks WHERE status='queued'",
        [],
        |row| row.get(0),
    )?;
    anyhow::ensure!(slots <= limit.saturating_sub(queued), TaskQueueFull);
    Ok(())
}
