use super::*;
use crate::repo::task_mutation_ledger::*;
use task_store::{LeaseStore, ReceiptStore};

#[test]
fn lease_contract_expiry_fences_the_original_worker_even_before_takeover() {
    let state = state_with_tasks_table();
    let mut driver = super::super::SqliteWorker(&state);
    let now = crate::now_ts_u64() as i64;
    insert_task(&state, "expired", "queued", None, now);
    let first = driver.claim().unwrap().unwrap();
    assert_eq!(first.task_id, "expired");
    assert!(driver.renew("expired", first.claim_attempt).unwrap());
    let owner = &state.worker.worker_id;
    let BeginTaskMutationOutcome::Acquired(mut lease) = begin_task_mutation(
        &state.core.db,
        owner,
        first.claim_attempt,
        "expired",
        "target-1",
        "fixture.save",
    )
    .unwrap() else {
        panic!("intent")
    };
    start_task_mutation_attempt(&state.core.db, &mut lease).unwrap();
    set_task_lease(
        &state,
        "expired",
        owner,
        now - 1,
        first.claim_attempt,
        now - 61,
    );
    assert!(!driver.renew("expired", first.claim_attempt).unwrap());
    assert!(!super::super::is_task_claim_active(&state, "expired", first.claim_attempt).unwrap());
    assert_worker_lease_lost(
        driver
            .checkpoint("expired", first.claim_attempt, "{}")
            .unwrap_err(),
        "update_task_checkpointed_result",
    );
    assert_worker_lease_lost(
        update_task_success(&state, "expired", first.claim_attempt, "{}").unwrap_err(),
        "update_task_success",
    );
    assert!(SqliteReceipts(&state.core.db)
        .receipt(&lease, "late", None)
        .unwrap_err()
        .is::<TaskMutationClaimRejected>());
    assert!(stored_result_json_optional(&state, "expired").is_none());
}
#[test]
fn lease_contract_handoff_preserves_confirmed_effects_and_rejects_stale_attempts() {
    let state = state_with_tasks_table();
    let mut driver = super::super::SqliteWorker(&state);
    let now = crate::now_ts_u64() as i64;
    insert_task(&state, "handoff", "queued", None, now);
    let first = driver.claim().unwrap().unwrap();
    assert!(driver.claim().unwrap().is_none());
    let owner = &state.worker.worker_id;
    let begin = |epoch| {
        begin_task_mutation(
            &state.core.db,
            owner,
            epoch,
            "handoff",
            "stable",
            "fixture.save",
        )
        .unwrap()
    };
    let BeginTaskMutationOutcome::Acquired(mut lease) = begin(first.claim_attempt) else {
        panic!("intent")
    };
    start_task_mutation_attempt(&state.core.db, &mut lease).unwrap();
    SqliteReceipts(&state.core.db)
        .receipt(&lease, "original", Some(&json!({"count":1})))
        .unwrap();
    let next = first.claim_attempt + 1;
    set_task_lease(&state, "handoff", owner, now + 300, next, now);
    assert!(!driver.renew("handoff", first.claim_attempt).unwrap());
    assert!(matches!(
        begin(next),
        BeginTaskMutationOutcome::ReplaySuppressed(_)
    ));
    driver.checkpoint("handoff", next, "{}").unwrap();
    assert!(!driver.renew("handoff", next).unwrap());
}
