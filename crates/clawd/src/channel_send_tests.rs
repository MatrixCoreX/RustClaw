use super::*;

#[tokio::test]
async fn local_io_failure_keeps_per_file_reason_and_other_accepted_parts() {
    use claw_core::channel_media_io::{ChannelMediaIoError, MediaIoOperation};
    let local = ChannelMediaIoError::from_io(
        MediaIoOperation::Read,
        &std::io::Error::new(std::io::ErrorKind::QuotaExceeded, "private exception path"),
    );
    let (_, progress) = capture_channel_send_progress(async {
        record_provider_message_id("accepted-text");
        let mut first_error = None;
        assert!(!record_wechat_part_result::<()>(
            &mut first_error,
            Err(local.to_string()),
            "file",
            0,
            None
        ));
        assert!(record_wechat_part_result(
            &mut first_error,
            Ok(()),
            "file",
            1,
            None
        ));
        record_provider_message_id("accepted-next-file");
    })
    .await;
    assert_eq!(
        progress.provider_message_ids,
        vec!["accepted-text", "accepted-next-file"]
    );
    assert_eq!(progress.part_failures.len(), 1);
    let failure = &progress.part_failures[0];
    assert_eq!(failure.error_code, "channel.media.local_quota_exceeded");
    assert_eq!(failure.message_key, "channel.error.delivery_failed");
    assert!(failure.actual_bytes.is_none() && failure.max_bytes.is_none());
    assert!(!failure.error_code.contains("private"));
}

#[test]
fn wechat_delivery_part_ids_are_stable_and_part_scoped() {
    let first = wechat_delivery_client_id("delivery:task-1:terminal", "text", 0);
    assert_eq!(
        first,
        wechat_delivery_client_id("delivery:task-1:terminal", "text", 0)
    );
    assert_ne!(
        first,
        wechat_delivery_client_id("delivery:task-1:terminal", "text", 1)
    );
    assert_ne!(
        first,
        wechat_delivery_client_id("delivery:task-1:terminal", "image", 0)
    );
}

#[test]
fn wechat_default_chunk_size_avoids_an_extra_part_for_long_results() {
    let max_chunk = WECHAT_TEXT_CHUNK_CHARS.saturating_sub(SEGMENT_PREFIX_MAX_CHARS);
    let chunks = chunk_text_for_channel(&"x".repeat(2_500), max_chunk);

    assert_eq!(WECHAT_TEXT_CHUNK_CHARS, 1_800);
    assert_eq!(chunks.len(), 2);
}

#[test]
fn wechat_part_failure_is_retained_without_suppressing_later_parts() {
    let mut first_error = None;
    let mut accepted = Vec::new();
    for (index, result) in [Ok(()), Err("video rejected".to_string()), Ok(())]
        .into_iter()
        .enumerate()
    {
        if record_wechat_part_result(&mut first_error, result, "fixture", index, None) {
            accepted.push(index);
        }
    }

    assert_eq!(accepted, vec![0, 2]);
    assert_eq!(first_error.as_deref(), Some("video rejected"));
}

#[test]
fn wechat_delivers_small_files_before_slow_media_without_reordering_images() {
    let root = std::env::temp_dir().join(format!(
        "agent-runtime-wechat-media-priority-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).expect("create media priority fixture");
    let video = root.join("clip.mp4");
    let audio = root.join("audio.wav");
    let transcript = root.join("transcript.txt");
    let image_one = root.join("01.jpg");
    let image_two = root.join("02.jpg");
    std::fs::write(&video, vec![0_u8; 4_096]).expect("write video fixture");
    std::fs::write(&audio, vec![0_u8; 2_048]).expect("write audio fixture");
    std::fs::write(&transcript, b"reviewed transcript").expect("write transcript fixture");
    std::fs::write(&image_one, vec![0_u8; 300]).expect("write image fixture");
    std::fs::write(&image_two, vec![0_u8; 100]).expect("write image fixture");

    let mut media = vec![
        WechatOutboundMedia {
            kind: WechatOutboundKind::Video,
            source: WechatOutboundSource::LocalPath(video.clone()),
        },
        // A derived audio artifact may arrive through a generic FILE token.
        WechatOutboundMedia {
            kind: WechatOutboundKind::File,
            source: WechatOutboundSource::LocalPath(audio.clone()),
        },
        WechatOutboundMedia {
            kind: WechatOutboundKind::Image,
            source: WechatOutboundSource::LocalPath(image_one.clone()),
        },
        WechatOutboundMedia {
            kind: WechatOutboundKind::Image,
            source: WechatOutboundSource::LocalPath(image_two.clone()),
        },
        WechatOutboundMedia {
            kind: WechatOutboundKind::File,
            source: WechatOutboundSource::LocalPath(transcript.clone()),
        },
    ];

    prioritize_wechat_outbound_media(&mut media);

    let paths = media
        .iter()
        .map(|item| match &item.source {
            WechatOutboundSource::LocalPath(path) => path.clone(),
            WechatOutboundSource::RemoteUrl(_) => panic!("unexpected remote fixture"),
        })
        .collect::<Vec<_>>();
    assert_eq!(paths, vec![transcript, audio, image_one, image_two, video]);
    std::fs::remove_dir_all(root).expect("remove media priority fixture");
}

#[test]
fn wechat_send_config_uses_persisted_login_token_when_tracked_config_is_empty() {
    let root = std::env::temp_dir().join(format!(
        "agent-runtime-wechat-config-{}",
        uuid::Uuid::new_v4()
    ));
    let config_dir = root.join("configs/channels");
    let session_dir = root.join("data/wechatd");
    std::fs::create_dir_all(&config_dir).expect("create config directory");
    std::fs::create_dir_all(&session_dir).expect("create session directory");
    std::fs::write(
        config_dir.join("wechat.toml"),
        r#"[wechat]
enabled = true
api_base_url = "https://ilinkai.weixin.qq.com"
bot_token = ""
text_chunk_chars = 1200
"#,
    )
    .expect("write wechat config");
    std::fs::write(
        session_dir.join("session.json"),
        r#"{"bot_token":"persisted-login-token","base_url":"https://ilinkai.weixin.qq.com"}"#,
    )
    .expect("write wechat session");

    let config = load_wechat_send_config_from_workspace(&root).expect("resolve config");
    assert_eq!(config.bot_token, "persisted-login-token");

    std::fs::remove_dir_all(root).expect("remove temp workspace");
}

#[tokio::test]
async fn channel_send_progress_survives_a_later_part_failure() {
    let (result, progress) = capture_channel_send_progress(async {
        record_provider_message_id("provider-part-1");
        record_channel_send_part_failure(
            "video",
            1,
            Some(Path::new("/tmp/fixture-video.mp4")),
            "channel_media_preflight_failed:channel_media_too_large:127140539:104857600",
        );
        Result::<(), String>::Err("later part failed".to_string())
    })
    .await;

    assert_eq!(result, Err("later part failed".to_string()));
    assert_eq!(progress.provider_message_ids, vec!["provider-part-1"]);
    assert_eq!(progress.part_failures.len(), 1);
    let failure = &progress.part_failures[0];
    assert_eq!(failure.part_kind, "video");
    assert_eq!(failure.part_index, 1);
    assert_eq!(failure.error_code, "channel_media_too_large");
    assert_eq!(failure.message_key, "channel.media.preflight.too_large");
    assert_eq!(failure.actual_bytes, Some(127_140_539));
    assert_eq!(failure.max_bytes, Some(104_857_600));
}
use axum::body::Bytes;
use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

#[test]
fn telegram_success_response_projects_stable_provider_message_id() {
    let body = r#"{"ok":true,"result":{"message_id":12345,"text":"private reply"}}"#;
    assert_eq!(
        telegram_message_id("send_text", body).as_deref(),
        Ok("12345")
    );
}

#[test]
fn telegram_url_buttons_are_extracted_for_the_shared_sender() {
    let (text, buttons) = extract_telegram_url_buttons(
        "Result\nBUTTON: Open：https://a.example\nBUTTON: Open：https://b.example",
    );
    assert_eq!(text, "Result");
    assert_eq!(
        buttons,
        vec![
            ("Open".to_string(), "https://a.example".to_string()),
            ("Open 2".to_string(), "https://b.example".to_string()),
        ]
    );

    let (text, buttons) = extract_telegram_url_buttons("BUTTON: Open:not-a-url");
    assert_eq!(text, "BUTTON: Open:not-a-url");
    assert!(buttons.is_empty());
}

#[test]
fn telegram_success_without_message_id_is_a_redacted_invalid_response() {
    let body = r#"{"ok":true,"result":{"text":"private reply"}}"#;
    let error = telegram_message_id("send_text", body).expect_err("missing id must fail");
    let decoded = ChannelProviderError::decode(&error).expect("machine provider error");
    assert_eq!(
        decoded.failure_class,
        claw_core::channel_provider_error::ChannelProviderFailureClass::InvalidResponse
    );
    assert!(!error.contains("private reply"));
}

#[test]
fn telegram_http_rate_limit_keeps_retry_after_without_response_prose() {
    let body = r#"{"ok":false,"error_code":429,"description":"private reply","parameters":{"retry_after":11}}"#;
    let encoded = provider_http_error(
        "telegram_bot",
        "send_text",
        reqwest::StatusCode::TOO_MANY_REQUESTS,
        body,
    );
    let decoded = ChannelProviderError::decode(&encoded).expect("machine provider error");
    assert_eq!(decoded.retry_after_seconds, Some(11));
    assert!(decoded.retryable);
    assert!(!encoded.contains("private reply"));
}

#[test]
fn open_platform_provider_codes_override_legacy_http_status_for_each_region() {
    for source_adapter in ["feishu_open_platform", "lark_open_platform"] {
        let encoded = provider_http_error(
            source_adapter,
            "send_text",
            reqwest::StatusCode::BAD_REQUEST,
            r#"{"code":230020,"msg":"private reply"}"#,
        );
        let decoded = ChannelProviderError::decode(&encoded).expect("machine provider error");
        assert_eq!(
            decoded.failure_class,
            claw_core::channel_provider_error::ChannelProviderFailureClass::RateLimited
        );
        assert_eq!(decoded.provider_error_code.as_deref(), Some("230020"));
        assert!(decoded.retryable);
        assert!(!encoded.contains("private reply"));
    }
}

#[test]
fn open_platform_monthly_quota_is_terminal_and_redacted() {
    let encoded = provider_http_error(
        "lark_open_platform",
        "send_text",
        reqwest::StatusCode::BAD_REQUEST,
        r#"{"code":99991403,"msg":"private reply"}"#,
    );
    let decoded = ChannelProviderError::decode(&encoded).expect("machine provider error");
    assert_eq!(
        decoded.failure_class,
        claw_core::channel_provider_error::ChannelProviderFailureClass::QuotaExhausted
    );
    assert!(!decoded.retryable);
    assert!(!encoded.contains("private reply"));
}

#[tokio::test]
async fn whatsapp_web_scheduled_send_is_blocked_by_default_with_machine_error() {
    let state = AppState::test_default_with_fixture_provider();
    assert!(!state.channels.whatsapp_web_allow_proactive_send);

    let encoded = send_whatsapp_web_bridge_text_message(
        &state,
        "recipient@s.whatsapp.net",
        "scheduled result",
        ChannelDeliverySource::ScheduledTask,
    )
    .await
    .expect_err("experimental proactive send must be opt-in");
    let error = ChannelProviderError::decode(&encoded).expect("machine provider error");
    assert_eq!(
        error.failure_class,
        claw_core::channel_provider_error::ChannelProviderFailureClass::PermissionDenied
    );
    assert_eq!(
        error.provider_error_code.as_deref(),
        Some("proactive_send_disabled")
    );
    assert!(!error.retryable);
}

#[tokio::test]
async fn whatsapp_web_media_uses_the_shared_result_endpoint_and_keeps_receipt_ids() {
    #[derive(Clone, Default)]
    struct BridgeState {
        text_calls: Arc<AtomicUsize>,
        result_calls: Arc<AtomicUsize>,
    }

    async fn send_text(State(state): State<BridgeState>) -> Json<serde_json::Value> {
        state.text_calls.fetch_add(1, Ordering::SeqCst);
        Json(json!({"ok": true, "message_ids": ["text-id"]}))
    }

    async fn send_result(
        State(state): State<BridgeState>,
        Json(payload): Json<serde_json::Value>,
    ) -> Json<serde_json::Value> {
        state.result_calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(payload["delivery_source"], "immediate_daemon");
        assert_eq!(payload["schema_version"], 1);
        assert_eq!(payload["text"], "result");
        assert_eq!(payload["media"][0]["kind"], "image");
        assert!(payload["media"][0]["path"]
            .as_str()
            .is_some_and(|path| path.ends_with("image.jpg")));
        Json(json!({"ok": true, "message_ids": ["caption-id", "image-id"]}))
    }

    let bridge_state = BridgeState::default();
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind bridge fixture");
    let address = listener.local_addr().expect("bridge fixture address");
    let app = Router::new()
        .route("/v1/send-text", post(send_text))
        .route("/v1/send-result", post(send_result))
        .with_state(bridge_state.clone());
    tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("serve bridge fixture");
    });

    let root = std::env::temp_dir().join(format!(
        "shared-whatsapp-web-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&root).expect("create bridge fixture directory");
    let image = root.join("image.jpg");
    std::fs::write(&image, b"image").expect("write bridge image fixture");
    let mut state = AppState::test_default_with_fixture_provider();
    state.skill_rt.workspace_root = root.clone();
    state.channels.whatsapp_web_enabled = true;
    state.channels.whatsapp_web_bridge_base_url = format!("http://{address}");
    let outcome = send_whatsapp_web_bridge_text_message(
        &state,
        "recipient@s.whatsapp.net",
        &format!("result\nIMAGE_FILE:{}", image.display()),
        ChannelDeliverySource::ImmediateDaemon,
    )
    .await
    .expect("shared bridge delivery");

    assert_eq!(bridge_state.text_calls.load(Ordering::SeqCst), 0);
    assert_eq!(bridge_state.result_calls.load(Ordering::SeqCst), 1);
    assert_eq!(outcome.provider_message_ids, vec!["caption-id", "image-id"]);
    std::fs::remove_dir_all(root).expect("remove bridge fixture directory");
}

#[tokio::test]
async fn shared_open_platform_sender_delivers_text_image_video_and_audio_for_both_regions() {
    use axum::extract::OriginalUri;
    use claw_core::channel_capabilities::ChannelAdapterKind;
    use claw_core::channel_ingress::FeishuReplyAnchor;

    #[derive(Clone, Default)]
    struct MockState {
        image_uploads: Arc<AtomicUsize>,
        file_uploads: Arc<AtomicUsize>,
        messages: Arc<Mutex<Vec<(String, serde_json::Value)>>>,
    }

    async fn mock_token() -> Json<serde_json::Value> {
        Json(json!({
            "tenant_access_token": "tenant-token",
            "expire": 7200
        }))
    }

    async fn mock_image_upload(
        State(state): State<MockState>,
        _body: Bytes,
    ) -> Json<serde_json::Value> {
        state.image_uploads.fetch_add(1, Ordering::SeqCst);
        Json(json!({"code": 0, "data": {"image_key": "image-key"}}))
    }

    async fn mock_file_upload(
        State(state): State<MockState>,
        _body: Bytes,
    ) -> Json<serde_json::Value> {
        state.file_uploads.fetch_add(1, Ordering::SeqCst);
        Json(json!({"code": 0, "data": {"file_key": "file-key"}}))
    }

    async fn mock_message(
        State(state): State<MockState>,
        OriginalUri(uri): OriginalUri,
        Json(payload): Json<serde_json::Value>,
    ) -> Json<serde_json::Value> {
        state
            .messages
            .lock()
            .expect("messages")
            .push((uri.to_string(), payload));
        Json(json!({"code": 0, "data": {"message_id": "om-shared-fixture"}}))
    }

    for (channel_tag, adapter, reply_in_thread) in [
        ("feishu", ChannelAdapterKind::FeishuOpenPlatform, None),
        (
            "feishu",
            ChannelAdapterKind::FeishuOpenPlatform,
            Some(false),
        ),
        ("feishu", ChannelAdapterKind::FeishuOpenPlatform, Some(true)),
        ("lark", ChannelAdapterKind::LarkOpenPlatform, None),
    ] {
        let mock_state = MockState::default();
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind open platform fixture");
        let address = listener.local_addr().expect("fixture address");
        let app = Router::new()
            .route(
                "/open-apis/auth/v3/tenant_access_token/internal",
                post(mock_token),
            )
            .route("/open-apis/im/v1/images", post(mock_image_upload))
            .route("/open-apis/im/v1/files", post(mock_file_upload))
            .route("/open-apis/im/v1/messages", post(mock_message))
            .route(
                "/open-apis/im/v1/messages/om_original/reply",
                post(mock_message),
            )
            .with_state(mock_state.clone());
        tokio::spawn(async move {
            axum::serve(listener, app)
                .await
                .expect("serve open platform fixture");
        });

        let root = std::env::temp_dir().join(format!(
            "shared-open-platform-{channel_tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).expect("create fixture directory");
        let image = root.join("image.jpg");
        let video = root.join("video.mp4");
        let audio = root.join("voice.opus");
        std::fs::write(&image, b"image").expect("write image fixture");
        std::fs::write(&video, b"video").expect("write video fixture");
        std::fs::write(&audio, b"audio").expect("write audio fixture");
        let answer = format!(
            "download complete\nIMAGE_FILE:{}\nVIDEO_FILE:{}\nVOICE_FILE:{}",
            image.display(),
            video.display(),
            audio.display()
        );
        let mut state = AppState::test_default_with_fixture_provider();
        state.skill_rt.workspace_root = root.clone();
        let reply = reply_in_thread.map(|in_thread| {
            FeishuReplyAnchor::sign(
                "app-secret",
                "app-id",
                "chat-id",
                "sender-id",
                "om_original",
                in_thread,
            )
            .expect("signed fixture")
        });
        let outcome = send_feishu_lark_answer(
            &state,
            channel_tag,
            adapter,
            &format!("http://{address}"),
            "app-id",
            "app-secret",
            "chat-id",
            &answer,
            reply.as_ref(),
        )
        .await
        .expect("shared open platform delivery");

        assert_eq!(mock_state.image_uploads.load(Ordering::SeqCst), 1);
        assert_eq!(mock_state.file_uploads.load(Ordering::SeqCst), 2);
        assert_eq!(outcome.provider_message_ids.len(), 4);
        let messages = mock_state.messages.lock().expect("messages");
        assert_eq!(
            messages
                .iter()
                .map(|(_, body)| body["msg_type"].as_str().unwrap_or_default())
                .collect::<Vec<_>>(),
            vec!["text", "image", "media", "audio"]
        );
        for (uri, body) in messages.iter() {
            if let Some(in_thread) = reply_in_thread {
                assert_eq!(uri, "/open-apis/im/v1/messages/om_original/reply");
                assert_eq!(body["reply_in_thread"], in_thread);
                assert!(body.get("receive_id").is_none());
            } else {
                assert_eq!(uri, "/open-apis/im/v1/messages?receive_id_type=chat_id");
                assert_eq!(body["receive_id"], "chat-id");
                assert!(body.get("reply_in_thread").is_none());
            }
        }
        std::fs::remove_dir_all(root).expect("remove fixture directory");
    }
}
