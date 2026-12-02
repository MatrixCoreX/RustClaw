use super::*;

const MESSAGE: &[u8] =
    br#"{"header":{"event_id":"event-1"},"event":{"content":"private test message"}}"#;

#[test]
fn acknowledged_event_survives_reopen_and_duplicate_delivery() {
    let workspace = tempfile::tempdir().unwrap();
    let inbox = EventInbox::open(workspace.path(), "app").unwrap();
    assert!(inbox.enqueue_provider_payload(b"bad json").is_err());
    assert!(inbox.enqueue_provider_payload(br#"{}"#).is_err());
    inbox.enqueue_provider_payload(MESSAGE).unwrap();
    drop(inbox);

    let inbox = EventInbox::open(workspace.path(), "app").unwrap();
    inbox.enqueue_provider_payload(MESSAGE).unwrap();
    assert!(inbox.enqueue("event-1", b"changed payload").is_err());
    let event = inbox.next(100).unwrap().unwrap();
    assert_eq!(inbox.payload(&event).unwrap(), MESSAGE);
    assert!(!event
        .ciphertext
        .windows(MESSAGE.len())
        .any(|part| part == MESSAGE));
    let other = EventInbox::open(workspace.path(), "other-app").unwrap();
    assert!(other.next(100).unwrap().is_none());
    inbox.finish(&event).unwrap();
    assert!(inbox.next(100).unwrap().is_none());
}

#[test]
fn pending_core_lease_and_retry_schedule_survive_reopen() {
    let workspace = tempfile::tempdir().unwrap();
    let inbox = EventInbox::open(workspace.path(), "app").unwrap();
    inbox.enqueue_provider_payload(MESSAGE).unwrap();
    let event = inbox.next(10).unwrap().unwrap();
    inbox.defer(&event, 10, Some(60)).unwrap();
    drop(inbox);

    let inbox = EventInbox::open(workspace.path(), "app").unwrap();
    assert!(inbox.next(59).unwrap().is_none());
    let event = inbox.next(60).unwrap().unwrap();
    assert_eq!(event.attempts, 1);
    inbox.defer(&event, 60, None).unwrap();
    assert!(inbox.next(69).unwrap().is_none());
    assert!(inbox.next(70).unwrap().is_some());
}

#[test]
fn missing_key_does_not_replace_existing_queue_key() {
    let workspace = tempfile::tempdir().unwrap();
    drop(EventInbox::open(workspace.path(), "app").unwrap());
    let key = workspace
        .path()
        .join("data/feishud/ingress")
        .join(sha256_hex(b"app"))
        .join("inbox.key");
    fs::remove_file(&key).unwrap();
    assert!(EventInbox::open(workspace.path(), "app").is_err());
    assert!(!key.exists());
}

#[cfg(unix)]
#[test]
fn workspace_alias_is_allowed_but_database_symlink_is_rejected() {
    let workspace = tempfile::tempdir().unwrap();
    let runtime = workspace.path().join("runtime");
    fs::create_dir(&runtime).unwrap();
    let alias = workspace.path().join("alias");
    std::os::unix::fs::symlink(&runtime, &alias).unwrap();
    drop(EventInbox::open(&alias, "app").unwrap());
    let database = runtime
        .join("data/feishud/ingress")
        .join(sha256_hex(b"app"))
        .join("events.sqlite");
    fs::rename(&database, runtime.join("external.sqlite")).unwrap();
    std::os::unix::fs::symlink(runtime.join("external.sqlite"), database).unwrap();
    assert!(EventInbox::open(&alias, "app").is_err());
}

#[tokio::test]
async fn reopened_inbox_hands_original_payload_to_core_and_removes_completed_event() {
    use crate::{FeishuConfig, FeishuSection};
    use axum::{routing::post, Json, Router};
    use serde_json::json;

    let directory = tempfile::tempdir().unwrap();
    {
        let accepting_inbox = EventInbox::open(directory.path(), "app").unwrap();
        accepting_inbox.enqueue_provider_payload(MESSAGE).unwrap();
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let core = tokio::spawn(async move {
        let app = Router::new()
            .route(
                "/v1/internal/channel-ingress/claim",
                post(|Json(body): Json<Value>| async move {
                    assert_eq!(body["provider_event_id"], "event-1");
                    assert_eq!(body["payload_sha256"], sha256_hex(MESSAGE));
                    Json(json!({"ok": true, "data": {
                        "schema_version": 1, "status": "acquired", "lease_token": "fixture-lease",
                    }}))
                }),
            )
            .route(
                "/v1/internal/channel-ingress/finish",
                post(|Json(body): Json<Value>| async move {
                    assert_eq!(body["outcome"], "completed");
                    assert_eq!(body["lease_token"], "fixture-lease");
                    Json(json!({"ok": true, "data": {"schema_version": 1, "status": "completed"}}))
                }),
            );
        axum::serve(listener, app).await.unwrap();
    });
    let state = AppState {
        config: FeishuConfig {
            feishu: FeishuSection {
                clawd_base_url: format!("http://{address}"),
                app_id: "app".to_string(),
                app_secret: "fixture-secret".to_string(),
                ..FeishuSection::default()
            },
        },
        client: reqwest::Client::new(),
        core_client: claw_core::channel_http::core_api_client_builder()
            .build()
            .unwrap(),
        token_cache: Arc::default(),
        bot_open_id: Arc::default(),
        diagnostics: Arc::default(),
        workspace_root: directory.path().to_path_buf(),
        pending_key_bind_by_chat: Arc::default(),
    };
    let inbox = Arc::new(EventInbox::open(directory.path(), "app").unwrap());
    assert!(inbox.next(now_seconds()).unwrap().is_some());
    let worker = tokio::spawn(drain(state, inbox.clone()));
    let drained = tokio::time::timeout(Duration::from_secs(5), async {
        while inbox
            .next(u64::try_from(i64::MAX).unwrap())
            .unwrap()
            .is_some()
        {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await;
    worker.abort();
    core.abort();
    drained.expect("queued event completed after replay");
}
