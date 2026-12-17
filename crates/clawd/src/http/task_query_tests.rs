use super::*;
use axum::{
    body::{to_bytes, Body},
    http::Request,
    routing::get,
};
use tower::ServiceExt;
#[tokio::test]
async fn child_query_preserves_exact_id_and_requires_its_owner() {
    let state = AppState::test_default_with_fixture_provider().with_seeded_db_schema();
    state.seed_test_auth_identity("query-owner", "user");
    state.seed_test_auth_identity("query-other", "user");
    let id = format!(
        "{}:child:review:{}",
        Uuid::new_v4(),
        Uuid::new_v4().simple()
    );
    state.core.db.get().unwrap().execute("INSERT INTO tasks(task_id,user_id,chat_id,user_key,channel,kind,payload_json,status,created_at,updated_at) VALUES(?1,1,1,'query-owner','ui','ask','{}','succeeded','1','1')",[&id]).unwrap();
    let app = Router::new()
        .route("/tasks/:id", get(get_task))
        .with_state(state);
    for key in [None, Some("query-other"), Some("query-owner")] {
        let mut request = Request::builder().uri(format!("/tasks/{id}"));
        if let Some(key) = key {
            request = request.header("x-agent-key", key);
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            if key == Some("query-owner") {
                StatusCode::OK
            } else {
                StatusCode::UNAUTHORIZED
            }
        );
        if key == Some("query-owner") {
            let body: serde_json::Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 1024 * 1024).await.unwrap())
                    .unwrap();
            assert_eq!(body["data"]["task_id"], id);
        }
    }
}

#[tokio::test]
async fn status_view_authorizes_and_projects_lifecycle_without_loading_diagnostics() {
    let state = AppState::test_default_with_fixture_provider().with_seeded_db_schema();
    state.seed_test_auth_identity("status-owner", "user");
    state.seed_test_auth_identity("status-other", "user");
    let id = Uuid::new_v4().to_string();
    let result = json!({
        "task_lifecycle": {
            "state": "cancel_requested",
            "resume_executor_result_projection": { "diagnostic": "x".repeat(1_500_000) }
        },
        "task_journal": {"trace": {"diagnostic":"y".repeat(1_000_000)}}
    });
    state
        .core
        .db
        .get()
        .unwrap()
        .execute(
            "INSERT INTO tasks(task_id,user_id,chat_id,user_key,channel,kind,payload_json,status,
         result_json,created_at,updated_at) VALUES(?1,1,1,'status-owner','ui','ask','{}',
         'canceled',?2,'1','1')",
            rusqlite::params![id, result.to_string()],
        )
        .unwrap();
    let app = Router::new()
        .route("/tasks/:id", get(get_task))
        .with_state(state);
    for (key, expected) in [
        ("status-other", StatusCode::UNAUTHORIZED),
        ("status-owner", StatusCode::OK),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/tasks/{id}?view=status"))
                    .header("x-agent-key", key)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        if expected == StatusCode::OK {
            let raw = to_bytes(response.into_body(), 4096).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&raw).unwrap();
            assert_eq!(body["data"]["status"], "canceled");
            assert_eq!(body["data"]["lifecycle"]["state"], "cancel_requested");
            assert!(body["data"]["result_json"].is_null());
        }
    }
}

#[tokio::test]
async fn channel_progress_view_keeps_wait_notice_and_skill_event_without_result_json() {
    let state = AppState::test_default_with_fixture_provider().with_seeded_db_schema();
    state.seed_test_auth_identity("channel-progress-owner", "user");
    let id = Uuid::new_v4().to_string();
    let result = json!({"task_journal":{"summary":{"task_lifecycle":{
        "state":"waiting","resume_reason":"resource_admission_wait","can_poll":true
    }}, "trace":{"diagnostic":"x".repeat(1_500_000)}}});
    state
        .core
        .db
        .get()
        .unwrap()
        .execute(
            "INSERT INTO tasks(task_id,user_id,chat_id,user_key,channel,kind,payload_json,status,
         result_json,created_at,updated_at) VALUES(?1,1,1,'channel-progress-owner','wechat','ask',
         '{}','running',?2,'1','1')",
            rusqlite::params![id, result.to_string()],
        )
        .unwrap();
    crate::task_event_transport::publish_event(&state, &id, "skill_progress", json!({
        "schema_version":1,"source":"skill_progress","data_only":true,
        "render_owner":"ui_cli_channel_projection","skill_name":"package_manager",
        "frame":{"schema_version":1,"record_type":"skill_progress","request_id":id,
                 "sequence":1,"kind":"progress","detail_key":"package_manager.operation.starting",
                 "params":{}}
    })).unwrap();
    let response = Router::new()
        .route("/tasks/:id", get(get_task))
        .with_state(state)
        .oneshot(
            Request::builder()
                .uri(format!("/tasks/{id}?view=progress"))
                .header("x-agent-key", "channel-progress-owner")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let raw = to_bytes(response.into_body(), 4096).await.unwrap();
    let task: TaskQueryResponse = serde_json::from_value(
        serde_json::from_slice::<serde_json::Value>(&raw).unwrap()["data"].clone(),
    )
    .unwrap();
    assert!(claw_core::channel_progress::task_is_waiting_for_resources(
        &task
    ));
    assert_eq!(
        task.skill_progress.unwrap()["payload"]["frame"]["detail_key"],
        "package_manager.operation.starting"
    );
    assert!(task.result_json.is_none());
}
