use super::*;
use crate::FeishuSection;
use axum::extract::State;
use axum::routing::{patch, post};
use axum::{Json, Router};
use std::sync::{Arc, Mutex};

#[test]
fn task_card_links_only_to_an_authenticated_console_page() {
    let config = FeishuConfig {
        feishu: FeishuSection {
            task_workbench_url: "https://console.example.invalid/runtime/".into(),
            ..FeishuSection::default()
        },
    };
    let content = card_content(&config, Uuid::nil(), Status::Confirmation, None, None, false);
    assert_eq!(content["header"]["title"]["content"], "Confirmation needed");
    assert_eq!(
        content["elements"][1]["actions"][0]["url"],
        "https://console.example.invalid/runtime/?page=tasks&task=00000000-0000-0000-0000-000000000000"
    );
    for invalid in [
        "http://console.example.invalid/",
        "https://name:password@console.example.invalid/",
        "https://console.example.invalid/?secret=value",
        "https://console.example.invalid/#fragment",
    ] {
        assert!(workbench_url(invalid, Uuid::nil()).is_none());
    }
}

#[tokio::test]
async fn task_card_posts_into_origin_thread_and_patches_only_changed_states() {
    type Requests = Arc<Mutex<Vec<Value>>>;
    async fn create(State(requests): State<Requests>, Json(body): Json<Value>) -> Json<Value> {
        requests.lock().unwrap().push(json!({"create": body}));
        Json(json!({"code": 0, "data": {"message_id": "om_card"}}))
    }
    async fn update(State(requests): State<Requests>, Json(body): Json<Value>) -> Json<Value> {
        requests.lock().unwrap().push(json!({"update": body}));
        Json(json!({"code": 0}))
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let requests = Requests::default();
    let router = Router::new()
        .route(
            "/open-apis/auth/v3/tenant_access_token/internal",
            post(|| async {
                Json(json!({"code": 0, "tenant_access_token": "fixture-token", "expire": 7200}))
            }),
        )
        .route("/open-apis/im/v1/messages/om_origin/reply", post(create))
        .route("/open-apis/im/v1/messages/om_card", patch(update))
        .with_state(requests.clone());
    let mock = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let id = Uuid::new_v4().to_string();
    let anchor = FeishuReplyAnchor::sign("secret", "app", "chat", "user", "om_origin", true);
    let mut card = TaskCard::new(&id, anchor, None).unwrap();
    let config = FeishuConfig {
        feishu: FeishuSection {
            api_base_url: format!("http://{address}"),
            app_id: "app".into(),
            app_secret: "secret".into(),
            ..FeishuSection::default()
        },
    };
    let client = Client::builder().no_proxy().build().unwrap();
    let cache = OpenPlatformTokenCache::default();
    let mut task = TaskQueryResponse {
        task_id: id.clone(),
        status: TaskStatus::Queued,
        execution_state: None,
        goal: None,
        task_plan: None,
        skill_progress: None,
        result_json: None,
        error_text: None,
        lifecycle: None,
    };
    for state in [
        TaskStatus::Queued,
        TaskStatus::Queued,
        TaskStatus::Running,
        TaskStatus::Succeeded,
    ] {
        task.status = state;
        task.execution_state = Some(TaskExecutionState::NeedsConfirmation);
        card.observe(&config, &client, &cache, "chat", &task).await;
    }
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0]["create"]["uuid"], id);
    assert_eq!(requests[0]["create"]["reply_in_thread"], true);
    assert!(requests[0]["create"].get("receive_id").is_none());
    for (request, title) in requests[1..]
        .iter()
        .zip(["Confirmation needed", "Task completed"])
    {
        let content: Value =
            serde_json::from_str(request["update"]["content"].as_str().unwrap()).unwrap();
        assert_eq!(content["header"]["title"]["content"], title);
    }
    mock.abort();
}
