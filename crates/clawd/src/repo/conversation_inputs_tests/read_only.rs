use super::*;

#[test]
fn restrictive_input_only_adopts_a_verified_read_only_target() {
    let db = database();
    let mut item = submission("safe-input");
    let verify = |input: &ConversationInputSubmission, mode| {
        verify_read_only_target(
            &db,
            "principal-1",
            input,
            crate::task_execution_policy::requests_read_only(mode),
        )
    };
    assert!(verify(&item, Some("safe")).is_ok());
    let id = Uuid::new_v4();
    item.expected_task_id = Some(id);
    assert!(verify(&item, Some("safe")).is_err());
    db.execute(
        "INSERT INTO tasks(task_id, principal_id, status) VALUES (?1,'principal-1','running')",
        [id.to_string()],
    )
    .unwrap();
    assert!(verify(&item, None).is_ok());
    assert!(verify(&item, Some(" SaFe ")).is_err());
    let mut payload = serde_json::json!({});
    crate::task_execution_policy::stamp_authenticated_submission_policy(
        &mut payload,
        None,
        Some("ui"),
        Some("safe"),
    )
    .unwrap();
    db.execute("UPDATE tasks SET payload_json=?1", [payload.to_string()])
        .unwrap();
    assert!(verify(&item, Some("safe")).is_ok());
    assert!(verify_read_only_target(&db, "principal-2", &item, true).is_err());
    item.delivery_mode = ConversationInputDeliveryMode::Defer;
    assert!(verify(&item, Some("safe")).is_err());
    assert!(verify(&item, None).is_ok());
}
