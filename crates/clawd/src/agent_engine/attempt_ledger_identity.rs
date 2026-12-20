use std::collections::HashSet;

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
    let step_key = |entry: &AttemptLedgerEntry| {
        entry.execution_step_id.as_ref().map(|step| {
            (
                step.clone(),
                entry.action_ref.clone(),
                entry.args_fingerprint.clone(),
            )
        })
    };
    let existing = &loop_state.attempt_ledger_entries;
    let mut steps: HashSet<_> = existing.iter().filter_map(step_key).collect();
    let mut ids: HashSet<_> = existing.iter().map(|e| e.attempt_id.clone()).collect();
    let mut legacy: HashSet<_> = existing
        .iter()
        .filter(|e| e.execution_step_id.is_none())
        .map(|e| e.attempt_id.clone())
        .collect();
    for mut entry in entries {
        let keyed = step_key(&entry);
        if let Some(key) = keyed {
            if !steps.insert(key) {
                continue;
            }
        } else if legacy.contains(&entry.attempt_id) {
            continue;
        }
        while !ids.insert(entry.attempt_id.clone()) {
            entry.attempt_id = format!("a{next}");
            next += 1;
        }
        if entry.execution_step_id.is_none() {
            legacy.insert(entry.attempt_id.clone());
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
