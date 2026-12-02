use super::*;
use claw_core::channel_ingress::{ChannelIngressAttachment, ChannelIngressEnvelope};
use claw_core::types::{ChannelKind, TaskKind};

fn test_state() -> (AppState, tempfile::TempDir, HeaderMap) {
    let mut state = AppState::test_default_with_fixture_provider().with_seeded_db_schema();
    let root = tempfile::tempdir().expect("isolated channel workspace");
    state.skill_rt.workspace_root = root.path().to_path_buf();
    std::fs::create_dir(root.path().join(".pids")).unwrap();
    claw_core::channel_http::publish_channel_access_key(root.path()).unwrap();
    let key = std::fs::read_to_string(root.path().join(".pids/channel-access.key")).unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(claw_core::channel_http::CHANNEL_ACCESS_HEADER, key.parse().unwrap());
    (state, root, headers)
}

fn pending_request(
    external_chat_id: &str,
    idempotency_key: &str,
    attachment: Option<&str>,
) -> PendingChannelRequestStoreRequest {
    let mut ingress = ChannelIngressEnvelope::new(ChannelKind::Whatsapp, "whatsapp_web")
        .with_external_ids("participant@s.whatsapp.net", external_chat_id)
        .with_message_id("provider-message-1")
        .with_context_token("provider-context-1");
    if let Some(path) = attachment {
        ingress.attachments.push(ChannelIngressAttachment {
            kind: "image".to_string(),
            path: path.to_string(),
            mime_type: Some("image/jpeg".to_string()),
            size: Some(1),
        });
    }
    PendingChannelRequestStoreRequest {
        idempotency_key: idempotency_key.to_string(),
        expires_in_seconds: Some(120),
        request: claw_core::types::SubmitTaskRequest {
            user_id: None,
            chat_id: None,
            user_key: None,
            channel: Some(ChannelKind::Whatsapp),
            external_user_id: Some("participant@s.whatsapp.net".to_string()),
            external_chat_id: Some(external_chat_id.to_string()),
            ingress: Some(ingress),
            idempotency_key: None,
            kind: TaskKind::Ask,
            payload: json!({"text": "continue original request"}),
        },
    }
}

#[tokio::test]
async fn feishu_retry_source_requires_the_original_owner_app_and_an_unstarted_private_task() {
    let (mut state, _root, mut headers) = test_state();
    state.channels.feishu_send_config = Some(crate::channel_send::FeishuSendConfig {
        app_id: "cli_fixture".into(), app_secret: "fixture".into(), api_base_url: String::new(),
    });
    let key = create_auth_key(&state, "user").unwrap();
    let identity = resolve_auth_identity_by_key(&state, &key).unwrap().unwrap();
    headers.insert("X-Agent-Key", key.parse().unwrap());
    let task_id = uuid::Uuid::new_v4();
    let ingress = ChannelIngressEnvelope::new(ChannelKind::Feishu, "feishu_open_platform")
        .with_account_id("cli_fixture")
        .with_external_ids("ou_origin", "oc_origin")
        .with_message_id("om_origin");
    let payload = json!({"text":"original task", "channel_ingress":ingress});
    crate::repo::submit::insert_submitted_task(
        &state, &task_id, identity.user_id, identity.chat_id, Some(&identity.user_key),
        ChannelKind::Feishu, Some("ou_origin"), Some("oc_origin"), Some("om_origin"),
        Some("retry-fixture"), "ask", &payload.to_string(),
    ).unwrap();
    let change = |status: &str, attempt: i64| {
        state.core.db.get().unwrap().execute(
            "UPDATE tasks SET status=?1, claim_attempt=?2 WHERE task_id=?3",
            rusqlite::params![status, attempt, task_id.to_string()],
        ).unwrap();
    };
    change("failed", 0);
    let request = || FeishuRetrySourceRequest {
        app_id: "cli_fixture".into(), task_id, open_id: "ou_origin".into(), chat_id: "oc_origin".into(),
    };
    let (status, Json(first)) = resolve_feishu_retry_source(State(state.clone()), headers.clone(), Json(request())).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first.data.unwrap()["text"], "original task");

    let mut other_chat = request();
    other_chat.chat_id = "oc_other".into();
    assert_eq!(resolve_feishu_retry_source(State(state.clone()), headers.clone(), Json(other_chat)).await.0, StatusCode::CONFLICT);
    assert_eq!(resolve_feishu_retry_source(State(state.clone()), HeaderMap::new(), Json(request())).await.0, StatusCode::FORBIDDEN);
    let mut other_owner = headers.clone();
    other_owner.insert("X-Agent-Key", create_auth_key(&state, "admin").unwrap().parse().unwrap());
    assert_eq!(resolve_feishu_retry_source(State(state.clone()), other_owner, Json(request())).await.0, StatusCode::CONFLICT);

    change("failed", 1);
    assert_eq!(resolve_feishu_retry_source(State(state.clone()), headers.clone(), Json(request())).await.0, StatusCode::CONFLICT);
    change("succeeded", 0);
    assert_eq!(resolve_feishu_retry_source(State(state.clone()), headers, Json(request())).await.0, StatusCode::CONFLICT);
}

#[tokio::test]
async fn private_binding_resumes_original_group_request_exactly_once() {
    let (state, _root, headers) = test_state();
    let user_key = create_auth_key(&state, "user").expect("create auth key");
    store_pending_channel_request(
        &state,
        &pending_request(
            "group@g.us",
            "pending:whatsapp_web:provider-message-1",
            None,
        ),
    )
    .expect("store group request");
    let bind = BindChannelKeyRequest {
        channel: ChannelKind::Whatsapp,
        telegram_bot_name: None,
        external_user_id: Some("participant@s.whatsapp.net".to_string()),
        external_chat_id: Some("participant@s.whatsapp.net".to_string()),
        user_key,
    };

    let (status, Json(first)) = bind_channel_key(State(state.clone()), headers.clone(), Json(bind.clone())).await;
    assert_eq!(status, StatusCode::OK);
    let first = first.data.expect("bind response");
    let first_resume = first.pending_resume.expect("pending resume");
    assert_eq!(first_resume.status, "submitted");
    assert_eq!(first_resume.external_chat_id.as_deref(), Some("group@g.us"));
    let first_task_id = first_resume.task_id.expect("resumed task id");

    let (status, Json(repeated)) = bind_channel_key(State(state.clone()), headers, Json(bind)).await;
    assert_eq!(status, StatusCode::OK);
    let repeated_task_id = repeated
        .data
        .and_then(|data| data.pending_resume)
        .and_then(|resume| resume.task_id)
        .expect("repeated resumed task id");
    assert_eq!(first_task_id, repeated_task_id);

    let db = state.core.db.get().expect("main db");
    let (count, external_chat_id): (i64, String) = db
        .query_row(
            "SELECT COUNT(*), MAX(external_chat_id) FROM tasks WHERE idempotency_key = ?1",
            ["pending:whatsapp_web:provider-message-1"],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read resumed task");
    assert_eq!(count, 1);
    assert_eq!(external_chat_id, "group@g.us");
    drop(db);

    let resolved = resolve_channel_binding_identity(
        &state,
        "whatsapp",
        Some("participant@s.whatsapp.net"),
        Some("group@g.us"),
    )
    .expect("resolve group binding");
    assert!(resolved.is_some(), "private binding should apply to original group participant");
}

#[tokio::test]
async fn missing_attachment_stops_resume_without_creating_task() {
    let (state, _root, headers) = test_state();
    let user_key = create_auth_key(&state, "user").expect("create auth key");
    store_pending_channel_request(
        &state,
        &pending_request(
            "participant@s.whatsapp.net",
            "pending:whatsapp_web:missing-attachment",
            Some("data/inbox/missing.jpg"),
        ),
    )
    .expect("store request");
    let (status, Json(response)) = bind_channel_key(
        State(state.clone()),
        headers,
        Json(BindChannelKeyRequest {
            channel: ChannelKind::Whatsapp,
            telegram_bot_name: None,
            external_user_id: Some("participant@s.whatsapp.net".to_string()),
            external_chat_id: Some("participant@s.whatsapp.net".to_string()),
            user_key,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let resume = response
        .data
        .and_then(|data| data.pending_resume)
        .expect("stopped resume");
    assert_eq!(resume.status, "invalid");
    assert_eq!(
        resume.error_code.as_deref(),
        Some("pending_request_attachment_missing")
    );
    assert!(resume.task_id.is_none());
    let db = state.core.db.get().expect("main db");
    let count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM tasks WHERE idempotency_key = ?1",
            ["pending:whatsapp_web:missing-attachment"],
            |row| row.get(0),
        )
        .expect("count tasks");
    assert_eq!(count, 0);
}

#[tokio::test]
async fn channel_access_is_required_and_bindings_stay_with_their_owner() {
    let (state, _root, headers) = test_state();
    let owner = create_auth_key(&state, "user").unwrap();
    let other = create_auth_key(&state, "user").unwrap();
    let make_request = |key| BindChannelKeyRequest {
        channel: ChannelKind::Wechat,
        telegram_bot_name: None,
        external_user_id: Some("fixture-user".into()),
        external_chat_id: Some("fixture-chat".into()),
        user_key: key,
    };
    let (status, _) =
        bind_channel_key(State(state.clone()), HeaderMap::new(), Json(make_request(owner.clone()))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) =
        bind_channel_key(State(state.clone()), headers.clone(), Json(make_request(owner.clone()))).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) =
        bind_channel_key(State(state.clone()), headers, Json(make_request(other))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let bound = resolve_channel_binding_identity(
        &state, "wechat", Some("fixture-user"), Some("fixture-chat"),
    ).unwrap().unwrap();
    assert_eq!(bound.user_key, owner);
}

#[tokio::test]
async fn scanned_channel_binding_completes_through_authenticated_adapter() {
    let (state, _root, headers) = test_state();
    let owner = create_auth_key(&state, "user").unwrap();
    let mut db = state.core.db.get().unwrap();
    let expires_at = (current_unix_ts() + 120).to_string();
    let session = create_pending_channel_bind_session(&mut db, "feishu", &owner, &expires_at).unwrap();
    drop(db);
    let detected = |actor: &str| DetectFeishuBindSessionRequest {
        bind_token: Some(session.bind_token.clone()),
        external_user_id: actor.into(),
        external_chat_id: "fixture-chat".into(),
    };
    let (status, _) = detect_feishu_bind_session_handler(
        State(state.clone()), HeaderMap::new(), Json(detected("fixture-scanner")),
    ).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, Json(response)) = detect_feishu_bind_session_handler(
        State(state.clone()), headers.clone(), Json(detected("fixture-scanner")),
    ).await;
    assert_eq!(status, StatusCode::OK);
    let data = response.data.unwrap();
    assert_eq!(data.session.unwrap().status, "bound");
    assert_eq!(data.identity.unwrap().user_key, owner);
    let (status, _) = detect_feishu_bind_session_handler(
        State(state), headers, Json(detected("different-fixture")),
    ).await;
    assert_eq!(status, StatusCode::CONFLICT);
}
