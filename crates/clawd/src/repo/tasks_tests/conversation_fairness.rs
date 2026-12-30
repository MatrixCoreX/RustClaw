use super::*;

fn burst(age: i64, lease: i64) -> crate::AppState {
    let state = state_with_tasks_table();
    let now = crate::now_ts_u64() as i64;
    insert_task(&state, "in-flight", "running", None, now - 60);
    insert_task(&state, "same-chat", "queued", None, now - age);
    insert_task(&state, "other-chat", "queued", None, now);
    let db = state.core.db.get().unwrap();
    db.execute(
        "UPDATE tasks SET lease_expires_at=?1 WHERE task_id='in-flight'",
        [now + lease],
    )
    .unwrap();
    db.execute(
        "UPDATE tasks SET external_chat_id='different' WHERE task_id='other-chat'",
        [],
    )
    .unwrap();
    drop(db);
    state
}

#[test]
fn claim_next_task_shares_bursts_without_blocking_busy_chats() {
    let state = burst(1, 60);
    assert_eq!(
        claim_next_task(&state).unwrap().unwrap().task_id,
        "other-chat"
    );
    assert_eq!(
        claim_next_task(&state).unwrap().unwrap().task_id,
        "same-chat"
    );
    assert!(claim_next_task(&state).unwrap().is_none());
}

#[test]
fn claim_next_task_restores_fifo_for_aged_work_and_expired_leases() {
    for (age, lease) in [(5, 60), (1, -1)] {
        let state = burst(age, lease);
        assert_eq!(
            claim_next_task(&state).unwrap().unwrap().task_id,
            "same-chat"
        );
    }
}

#[test]
fn claim_next_task_keeps_not_due_work_parked() {
    let state = burst(1, 60);
    state
        .core
        .db
        .get()
        .unwrap()
        .execute(
            "UPDATE tasks SET result_json=?1 WHERE task_id='other-chat'",
            [json!({"task_lifecycle":{"next_check_after":crate::now_ts_u64()+600}}).to_string()],
        )
        .unwrap();
    assert_eq!(
        claim_next_task(&state).unwrap().unwrap().task_id,
        "same-chat"
    );
    assert!(claim_next_task(&state).unwrap().is_none());
}
