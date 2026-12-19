use super::{AttemptLedgerEntry, LoopState, Value};

pub(in crate::agent_engine) fn restore_attempt_ledger_snapshot(
    loop_state: &mut LoopState,
    snapshot: &Value,
) {
    let Ok(entries) = serde_json::from_value::<Vec<AttemptLedgerEntry>>(snapshot.clone()) else {
        return;
    };
    // Older parallel batches assigned each child the same local ID. Keep every
    // distinct executed step, and make restoring the same snapshot idempotent.
    let mut next =
        next_attempt_number(&entries).max(next_attempt_number(&loop_state.attempt_ledger_entries));
    for mut entry in entries {
        if loop_state.attempt_ledger_entries.iter().any(|existing| {
            match (&entry.execution_step_id, &existing.execution_step_id) {
                (Some(step), Some(other)) => {
                    step == other
                        && entry.action_ref == existing.action_ref
                        && entry.args_fingerprint == existing.args_fingerprint
                }
                (None, None) => entry.attempt_id == existing.attempt_id,
                _ => false,
            }
        }) {
            continue;
        }
        if loop_state
            .attempt_ledger_entries
            .iter()
            .any(|e| e.attempt_id == entry.attempt_id)
        {
            entry.attempt_id = format!("a{next}");
            next += 1;
        }
        loop_state.attempt_ledger_entries.push(entry);
    }
}

pub(super) fn next_attempt_number(entries: &[AttemptLedgerEntry]) -> u128 {
    // Compaction can remove entries in the middle of a sequence.
    entries
        .iter()
        .filter_map(|entry| entry.attempt_id.strip_prefix('a')?.parse::<u64>().ok())
        .max()
        .unwrap_or_default() as u128
        + 1
}

pub(in crate::agent_engine) fn merge_parallel_attempts(
    target: &mut LoopState,
    baseline: &LoopState,
    child: &LoopState,
) {
    let first = next_attempt_number(&target.attempt_ledger_entries);
    for (offset, entry) in child
        .attempt_ledger_entries
        .iter()
        .skip(baseline.attempt_ledger_entries.len())
        .enumerate()
    {
        let mut entry = entry.clone();
        entry.attempt_id = format!("a{}", first + offset as u128);
        target.attempt_ledger_entries.push(entry);
    }
}
