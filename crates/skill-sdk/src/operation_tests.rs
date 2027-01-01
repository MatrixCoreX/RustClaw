use tempfile::tempdir;

use super::*;

#[test]
fn operations_are_durable_cancelable_and_recover_interrupted_state() {
    let root = tempdir().expect("tempdir");
    let store = SkillOperationStore::new(root.path());
    let queued = store
        .create("demo_skill", OperationAction::Install)
        .expect("create");
    let running = store
        .transition(
            &queued.operation_id,
            OperationStatus::Running,
            OperationStage::Build,
            None,
            None,
        )
        .expect("running");
    assert_eq!(store.get(&running.operation_id).expect("reload"), running);
    assert!(
        store
            .request_cancel(&running.operation_id)
            .expect("cancel")
            .cancel_requested
    );
    let recovered = store.recover_interrupted().expect("recover");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].status, OperationStatus::Failure);
    assert_eq!(
        recovered[0].failure.as_ref().expect("failure").error_code,
        "operation_interrupted"
    );
}

#[test]
fn terminal_operation_cannot_be_rewritten() {
    let root = tempdir().expect("tempdir");
    let store = SkillOperationStore::new(root.path());
    let queued = store
        .create("demo_skill", OperationAction::Remove)
        .expect("create");
    store
        .transition(
            &queued.operation_id,
            OperationStatus::Success,
            OperationStage::Success,
            None,
            Some(serde_json::json!({"removed": true})),
        )
        .expect("terminal");
    let error = store
        .transition(
            &queued.operation_id,
            OperationStatus::Failure,
            OperationStage::Failure,
            None,
            None,
        )
        .expect_err("terminal immutable");
    assert_eq!(error.code, "operation_already_terminal");
}

#[test]
fn operation_failure_diagnostics_must_be_bounded_and_redacted() {
    let root = tempdir().expect("tempdir");
    let store = SkillOperationStore::new(root.path());
    let queued = store
        .create("demo_skill", OperationAction::Install)
        .expect("create");
    let unsafe_failure = OperationFailure {
        error_code: "dependency_failed".to_string(),
        message_key: "skill_store.dependency_failed".to_string(),
        phase: Some("dependencies".to_string()),
        retryable: true,
        diagnostic: Some("API_TOKEN=do-not-persist".to_string()),
    };
    let error = store
        .transition(
            &queued.operation_id,
            OperationStatus::Failure,
            OperationStage::Failure,
            Some(unsafe_failure),
            None,
        )
        .expect_err("unredacted diagnostic must be rejected");
    assert_eq!(error.code, "operation_diagnostic_unsafe");
    assert_eq!(
        store
            .get(&queued.operation_id)
            .expect("operation intact")
            .status,
        OperationStatus::Queued
    );

    let safe = crate::secret_scan::redact_diagnostics("API_TOKEN=do-not-persist");
    store
        .transition(
            &queued.operation_id,
            OperationStatus::Failure,
            OperationStage::Failure,
            Some(OperationFailure {
                error_code: "dependency_failed".to_string(),
                message_key: "skill_store.dependency_failed".to_string(),
                phase: Some("dependencies".to_string()),
                retryable: true,
                diagnostic: Some(safe.clone()),
            }),
            None,
        )
        .expect("redacted diagnostic accepted");
    let persisted =
        std::fs::read_to_string(store.root().join(format!("{}.json", queued.operation_id)))
            .expect("read durable operation");
    assert!(persisted.contains(&safe));
    assert!(!persisted.contains("do-not-persist"));
}

#[test]
fn recent_window_matches_full_history_and_keeps_older_active_operations() {
    let root = tempdir().unwrap();
    let store = SkillOperationStore::new(root.path());
    assert_eq!(store.recent_with_active(20).unwrap(), (None, vec![]));
    for id in (1..=75).rev() {
        let mut op = store
            .create("demo_skill", OperationAction::Install)
            .unwrap();
        fs::remove_file(store.operation_path(&op.operation_id).unwrap()).unwrap();
        op.operation_id = Uuid::from_u128(id).to_string();
        op.created_at_unix = (id / 5) as u64;
        if id > 3 {
            op.status = OperationStatus::Success;
            op.stage = OperationStage::Success;
        }
        store.write_unlocked(&op).unwrap();
    }
    fs::write(store.root().join("invalid.json"), "{").unwrap();
    let history = store.list().unwrap();
    assert_eq!(history.len(), 75);
    assert_eq!(store.latest_active().unwrap().as_ref(), history.get(2));
    for limit in [0, 1, 20, 74, 75, 80] {
        let (active, recent) = store.recent_with_active(limit).unwrap();
        assert_eq!(active.as_ref(), history.get(2));
        let expected: Vec<_> = history.iter().rev().take(limit).cloned().collect();
        assert_eq!(recent, expected);
    }
    assert_eq!(store.recover_interrupted().unwrap().len(), 3);
    assert!(store.recent_with_active(20).unwrap().0.is_none());
    assert_eq!(store.list().unwrap().len(), history.len());
}

#[test]
fn recent_window_tracks_external_changes_and_separate_roots() {
    let root = tempdir().unwrap();
    let store = SkillOperationStore::new(root.path());
    let other = SkillOperationStore::new(root.path().join("other"));
    let mut older = store
        .create("demo_skill", OperationAction::Install)
        .unwrap();
    older.created_at_unix = 1;
    older.status = OperationStatus::Success;
    older.stage = OperationStage::Success;
    store.write_unlocked(&older).unwrap();
    let mut newest = store.create("demo_skill", OperationAction::Remove).unwrap();
    newest.status = OperationStatus::Success;
    newest.stage = OperationStage::Success;
    store.write_unlocked(&newest).unwrap();
    for _ in 0..2 {
        assert_eq!(
            store.recent_with_active(1).unwrap(),
            (None, vec![newest.clone()])
        );
    }
    let path = store.operation_path(&older.operation_id).unwrap();
    older.status = OperationStatus::Queued;
    older.stage = OperationStage::Queued;
    fs::write(&path, serde_json::to_vec(&older).unwrap()).unwrap();
    assert_eq!(
        store.recent_with_active(1).unwrap(),
        (Some(older.clone()), vec![newest.clone()])
    );
    assert_eq!(
        store.recent_with_active(0).unwrap(),
        (Some(older.clone()), vec![])
    );
    assert_eq!(store.recover_interrupted().unwrap().len(), 1);
    assert_eq!(
        store.recent_with_active(1).unwrap(),
        (None, vec![newest.clone()])
    );
    older.created_at_unix = newest.created_at_unix + 1;
    older.updated_at_unix = older.created_at_unix;
    older.heartbeat_at_unix = older.created_at_unix;
    older.stages[0].recorded_at_unix = older.created_at_unix;
    store.write_unlocked(&older).unwrap();
    assert_eq!(
        store.recent_with_active(1).unwrap(),
        (Some(older.clone()), vec![older])
    );
    fs::remove_file(path).unwrap();
    assert_eq!(
        store.recent_with_active(1).unwrap(),
        (None, vec![newest.clone()])
    );
    let isolated = other
        .create("second_skill", OperationAction::Install)
        .unwrap();
    assert_eq!(other.recent_with_active(1).unwrap().0, Some(isolated));
    assert_eq!(store.recent_with_active(1).unwrap(), (None, vec![newest]));
}

#[test]
fn edits_through_unwatched_links_are_visible() {
    let root = tempdir().unwrap();
    let store = SkillOperationStore::new(root.path());
    let mut op = store
        .create("demo_skill", OperationAction::Install)
        .unwrap();
    let alias = root.path().join("outside.json");
    let original = store.operation_path(&op.operation_id).unwrap();
    fs::hard_link(original, &alias).unwrap();
    let mut other = store.create("demo_skill", OperationAction::Remove).unwrap();
    other.created_at_unix = 2;
    other.status = OperationStatus::Success;
    other.stage = OperationStage::Success;
    store.write_unlocked(&other).unwrap();
    op.created_at_unix = 1;
    op.status = OperationStatus::Success;
    op.stage = OperationStage::Success;
    fs::write(&alias, serde_json::to_vec(&op).unwrap()).unwrap();
    assert_eq!(
        store.recent_with_active(1).unwrap(),
        (None, vec![other.clone()])
    );
    op.status = OperationStatus::Queued;
    op.stage = OperationStage::Queued;
    fs::write(&alias, serde_json::to_vec(&op).unwrap()).unwrap();
    assert_eq!(
        store.recent_with_active(1).unwrap(),
        (Some(op), vec![other])
    );
}
