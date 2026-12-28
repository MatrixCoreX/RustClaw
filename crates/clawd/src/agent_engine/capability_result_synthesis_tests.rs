use claw_core::capability_result::{
    ArtifactRef, ArtifactVisibility, CapabilityDelivery, CapabilityDeliveryIntent,
    CapabilityResultEnvelope, CapabilityResultStatus, Continuation, ContinuationKind,
    StructuredError,
};
use serde_json::json;
use sha2::Digest;

use super::{
    append_selected_retrieval_citations, append_user_delivery_artifact_tokens,
    attach_reviewed_transcript_artifact, attach_unreviewed_transcript_fallback,
    audio_transcript_label, bounded_result, conflicting_evidence_ids_are_valid,
    eligible_for_capability_result_synthesis, has_companion_user_delivery_artifacts,
    normalize_transcript_script_for_language, normalized_transcript_language,
    pending_transcript_review, safe_transcript_filename, scheduled_terminal_step_is_synthesizable,
    selected_evidence_ids_are_valid, selected_retrieval_evidence_is_current,
    split_transcript_chunks, synthesis_evidence_catalog, transcript_review_contract,
    FALLBACK_TRANSCRIPT_REVISION_CHUNK_CHARS, MAX_RESULT_JSON_CHARS,
};
use crate::agent_engine::{AgentRunContext, LoopState};

#[test]
fn ordinary_free_response_uses_generic_synthesis() {
    let mut loop_state = LoopState::default();
    loop_state
        .capability_results
        .push(CapabilityResultEnvelope::ok(
            "filesystem.list",
            Some("list".to_string()),
            json!({"entries": ["README.md"]}),
        ));
    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&AgentRunContext::default())
    ));
}

#[test]
fn scheduled_terminal_step_can_synthesize_a_bounded_requested_page() {
    let mut result = CapabilityResultEnvelope::ok(
        "filesystem.list",
        Some("list".to_string()),
        json!({"entries": ["one", "two", "three"]}),
    );
    result.continuation = Some(Continuation {
        kind: ContinuationKind::Opaque,
        reference: Some("cursor:3".to_string()),
        poll_after_ms: None,
        state: json!({"next_cursor": 3}),
    });
    let mut loop_state = LoopState::default();
    loop_state.capability_results.push(result.clone());

    assert!(!eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&AgentRunContext::default())
    ));
    assert!(scheduled_terminal_step_is_synthesizable(&[result]));
}

#[test]
fn latest_successful_transcription_contract_drives_review() {
    let mut earlier_result = CapabilityResultEnvelope::ok(
        "media_download.download",
        Some("download".to_string()),
        json!({"extra": {"saved_files": [{"artifact_role": "original_video"}]}}),
    );
    earlier_result.delivery.intent = CapabilityDeliveryIntent::Silent;
    let results = vec![
        earlier_result,
        CapabilityResultEnvelope::ok(
            "audio.transcribe",
            Some("transcribe".to_string()),
            json!({
                "extra": {
                    "transcription_review": {
                        "required": true,
                        "raw_text": "first",
                        "response_language": "en",
                        "source": "configured_stt"
                    }
                }
            }),
        ),
        CapabilityResultEnvelope::ok(
            "local_asr.transcribe",
            Some("transcribe".to_string()),
            json!({
                "extra": {
                    "transcription_review": {
                        "required": true,
                        "raw_text": "今天天汽很好",
                        "response_language": "zh-CN",
                        "source": "media_download_local_asr",
                        "delivery": {
                            "mode": "inline_and_artifact",
                            "text_filename": "transcript.txt"
                        }
                    }
                }
            }),
        ),
    ];

    let contract = transcript_review_contract(&results).expect("review contract");
    assert!(pending_transcript_review(&results));
    assert_eq!(contract.result_index, 2);
    assert_eq!(contract.raw_text, "今天天汽很好");
    assert_eq!(contract.response_language, "zh-CN");
    assert_eq!(contract.text_filename, "transcript.txt");

    let loop_state = LoopState {
        capability_results: results.into(),
        ..LoopState::default()
    };
    let context = AgentRunContext {
        output_contract: Some(crate::IntentOutputContract {
            delivery_required: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert!(!eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&context)
    ));
    assert!(pending_transcript_review(&loop_state.capability_results));
}

#[test]
fn transcript_review_requires_its_own_terminal_model_synthesis_result() {
    let mut silent = CapabilityResultEnvelope::ok(
        "local_asr.transcribe",
        Some("transcribe".to_string()),
        json!({
            "extra": {
                "transcription_review": {
                    "required": true,
                    "raw_text": "待校对文本"
                }
            }
        }),
    );
    silent.delivery.intent = CapabilityDeliveryIntent::Silent;
    assert!(!pending_transcript_review(&[silent]));

    let mut waiting = CapabilityResultEnvelope::ok(
        "local_asr.transcribe",
        Some("transcribe".to_string()),
        json!({
            "extra": {
                "transcription_review": {
                    "required": true,
                    "raw_text": "待校对文本"
                }
            }
        }),
    );
    waiting.status = CapabilityResultStatus::Waiting;
    waiting.continuation = Some(Continuation {
        kind: ContinuationKind::Poll,
        reference: Some("job-transcript".to_string()),
        poll_after_ms: Some(1_000),
        state: json!({}),
    });
    assert!(!pending_transcript_review(&[waiting]));
}

#[test]
fn transcript_chunks_are_unicode_safe_and_bounded() {
    let source = format!(
        "{}。{}",
        "甲".repeat(FALLBACK_TRANSCRIPT_REVISION_CHUNK_CHARS),
        "乙".repeat(500)
    );
    let chunks = split_transcript_chunks(&source, FALLBACK_TRANSCRIPT_REVISION_CHUNK_CHARS);

    assert!(chunks.len() >= 2);
    assert!(chunks
        .iter()
        .all(|chunk| chunk.chars().count() <= FALLBACK_TRANSCRIPT_REVISION_CHUNK_CHARS));
    assert_eq!(chunks.concat(), source);
}

#[test]
fn transcript_language_and_filename_are_safely_normalized() {
    assert_eq!(
        normalized_transcript_language("request-language", "zh-CN"),
        "zh-CN"
    );
    assert_eq!(normalized_transcript_language("ja-JP", "zh-CN"), "ja-JP");
    let filename = safe_transcript_filename("../最终稿");
    assert!(!filename.contains('/'));
    assert!(filename.ends_with(".txt"));
}

#[test]
fn final_transcript_script_normalization_follows_structured_language_tag() {
    let source = "繁體中文 software v2.7，資料庫 2026-08-12";

    assert_eq!(
        normalize_transcript_script_for_language(source, "zh-CN"),
        "繁体中文 software v2.7，资料库 2026-08-12"
    );
    assert_eq!(
        normalize_transcript_script_for_language(source, "zh-Hans-SG"),
        "繁体中文 software v2.7，资料库 2026-08-12"
    );
    assert_eq!(
        normalize_transcript_script_for_language(source, "zh-TW"),
        source
    );
    assert_eq!(
        normalize_transcript_script_for_language(source, "en"),
        source
    );

    let already_simplified = "为什么使用软件和数据库？";
    assert_eq!(
        normalize_transcript_script_for_language(already_simplified, "zh-CN"),
        already_simplified
    );
    assert_eq!(
        normalize_transcript_script_for_language("為什麼？", "zh-CN"),
        "为什么？"
    );
}

#[test]
fn reviewed_transcript_text_and_artifact_override_save_only_for_explicit_delivery() {
    let mut result = CapabilityResultEnvelope::ok(
        "media.transcribe",
        Some("transcribe".to_string()),
        json!({
            "extra": {
                "delivery": {
                    "intent": "save_only",
                    "deliver_to_user": false
                }
            }
        }),
    );
    let artifact = serde_json::from_value::<ArtifactRef>(json!({
        "id": "transcript-review:fixture",
        "path": ".agent-runtime/artifacts/transcript-review/task/transcript.txt",
        "media_type": "text/plain; charset=utf-8"
    }))
    .expect("artifact fixture");

    let answer = attach_reviewed_transcript_artifact(
        &mut result,
        artifact,
        "transcript.txt",
        "完整校对文本。",
        "音频转写",
    )
    .expect("attach reviewed transcript");

    assert_eq!(result.delivery.intent, CapabilityDeliveryIntent::Artifact);
    assert_eq!(
        result.data.pointer("/extra/delivery/deliver_to_user"),
        Some(&json!(true))
    );
    assert_eq!(
        result.data.pointer("/extra/delivery/intent"),
        Some(&json!("artifact"))
    );
    assert_eq!(result.artifacts.len(), 1);
    assert_eq!(
        result.artifacts[0].visibility,
        Some(ArtifactVisibility::UserDelivery)
    );
    assert_eq!(
        result.artifacts[0].artifact_role.as_deref(),
        Some("transcript_text")
    );
    assert_eq!(
        result.artifacts[0].filename.as_deref(),
        Some("transcript.txt")
    );
    assert_eq!(answer, "音频转写:\n完整校对文本。");
}

#[test]
fn transcript_bundle_keeps_video_audio_and_transcript_delivery_tokens() {
    let mut download = CapabilityResultEnvelope::ok(
        "media_download.download",
        Some("download".to_string()),
        json!({
            "extra": {
                "delivery": {"intent": "artifact", "deliver_to_user": true},
                "processing_inputs": {
                    "video_audio": {
                        "status": "available",
                        "path": "/workspace/clip_video_audio.wav",
                        "filename": "clip_video_audio.wav",
                        "mime_type": "audio/x-wav",
                        "artifact_role": "extracted_audio"
                    }
                }
            }
        }),
    );
    download.delivery.intent = CapabilityDeliveryIntent::Artifact;
    download.artifacts.push(
        serde_json::from_value::<ArtifactRef>(json!({
            "id": "a_video",
            "artifact_ref": "artifact:task/task-1/a_video",
            "path": "/workspace/clip.mp4",
            "filename": "clip.mp4",
            "media_type": "video/mp4",
            "artifact_role": "original_video",
            "visibility": "user_delivery"
        }))
        .expect("video artifact"),
    );

    let mut transcribe = CapabilityResultEnvelope::ok(
        "audio.transcribe",
        Some("transcribe".to_string()),
        json!({"extra": {}}),
    );
    let transcript = serde_json::from_value::<ArtifactRef>(json!({
        "id": "transcript-review:fixture",
        "path": ".agent-runtime/artifacts/transcript-review/task/transcript.txt",
        "media_type": "text/plain; charset=utf-8"
    }))
    .expect("transcript artifact");
    let answer = attach_reviewed_transcript_artifact(
        &mut transcribe,
        transcript,
        "transcript.txt",
        "完整校对文本。",
        "音频转写",
    )
    .expect("attach reviewed transcript");
    let results = vec![download, transcribe];
    assert!(has_companion_user_delivery_artifacts(&results));
    let merged = append_user_delivery_artifact_tokens(answer, &results, "task-1");
    assert!(merged.contains("完整校对文本。"));
    assert!(merged.contains("VIDEO_FILE:artifact:task/task-1/a_video"));
    assert!(merged.contains("FILE:/workspace/clip_video_audio.wav"));
    assert_eq!(
        merged
            .lines()
            .filter(|line| *line == "FILE:artifact:task/task-1/transcript-review:fixture")
            .count(),
        1
    );
    assert!(!merged.contains("FILE:.agent-runtime/artifacts/transcript-review/"));
    assert!(super::transcript_bundle_delivery_is_complete(
        &merged, &results, "task-1"
    ));
}

fn image_audio_transcript_results() -> Vec<CapabilityResultEnvelope> {
    let mut download = CapabilityResultEnvelope::ok(
        "media_download.download",
        Some("download".to_string()),
        json!({
            "extra": {
                "delivery": {"intent": "artifact", "deliver_to_user": true}
            }
        }),
    );
    download.delivery.intent = CapabilityDeliveryIntent::Artifact;
    download.artifacts.push(
        serde_json::from_value::<ArtifactRef>(json!({
            "id": "a_image",
            "artifact_ref": "artifact:task/task-1/a_image",
            "path": "/workspace/post.webp",
            "filename": "post.webp",
            "media_type": "image/webp",
            "artifact_role": "original_image",
            "visibility": "user_delivery"
        }))
        .expect("image artifact"),
    );
    download.artifacts.push(
        serde_json::from_value::<ArtifactRef>(json!({
            "id": "a_audio",
            "artifact_ref": "artifact:task/task-1/a_audio",
            "path": "/workspace/post_background_audio.mp3",
            "filename": "post_background_audio.mp3",
            "media_type": "audio/mpeg",
            "artifact_role": "background_audio",
            "visibility": "user_delivery"
        }))
        .expect("background audio artifact"),
    );
    let mut transcribe = CapabilityResultEnvelope::ok(
        "audio.transcribe",
        Some("transcribe".to_string()),
        json!({"extra": {}}),
    );
    let transcript = serde_json::from_value::<ArtifactRef>(json!({
        "id": "transcript-review:fixture",
        "path": ".agent-runtime/artifacts/transcript-review/task/transcript.txt",
        "media_type": "text/plain; charset=utf-8"
    }))
    .expect("transcript artifact");
    attach_reviewed_transcript_artifact(
        &mut transcribe,
        transcript,
        "transcript.txt",
        "完整校对文本。",
        "音频转写",
    )
    .expect("attach reviewed transcript");
    vec![download, transcribe]
}

#[test]
fn transcript_bundle_keeps_image_background_audio_and_transcript_delivery_tokens() {
    let results = image_audio_transcript_results();
    assert!(has_companion_user_delivery_artifacts(&results));
    let merged = append_user_delivery_artifact_tokens(
        "音频转写:\n完整校对文本。".to_string(),
        &results,
        "task-1",
    );
    assert!(merged.contains("IMAGE_FILE:artifact:task/task-1/a_image"));
    assert!(merged.contains("FILE:artifact:task/task-1/a_audio"));
    assert!(merged.contains("FILE:artifact:task/task-1/transcript-review:fixture"));
    assert!(!merged.contains("VIDEO_FILE:"));
    assert!(super::transcript_bundle_delivery_is_complete(
        &merged, &results, "task-1"
    ));
    assert!(!super::transcript_bundle_delivery_is_complete(
        "IMAGE_FILE:artifact:task/task-1/a_image\nFILE:artifact:task/task-1/a_audio",
        &results,
        "task-1"
    ));
}

#[test]
fn transcript_only_bundle_is_complete_without_video_companion() {
    let mut transcribe = CapabilityResultEnvelope::ok(
        "audio.transcribe",
        Some("transcribe".to_string()),
        json!({"extra": {}}),
    );
    let transcript = serde_json::from_value::<ArtifactRef>(json!({
        "id": "transcript-review:fixture",
        "path": ".agent-runtime/artifacts/transcript-review/task/transcript.txt",
        "media_type": "text/plain; charset=utf-8"
    }))
    .expect("transcript artifact");
    let answer = attach_reviewed_transcript_artifact(
        &mut transcribe,
        transcript,
        "transcript.txt",
        "完整校对文本。",
        "音频转写",
    )
    .expect("attach reviewed transcript");
    let results = vec![transcribe];
    let merged = append_user_delivery_artifact_tokens(answer, &results, "task-1");
    assert!(!has_companion_user_delivery_artifacts(&results));
    assert!(merged.contains("FILE:artifact:task/task-1/transcript-review:fixture"));
    assert!(super::transcript_bundle_delivery_is_complete(
        &merged, &results, "task-1"
    ));
}

#[test]
fn labeled_delivery_mentions_still_append_clean_companion_tokens() {
    let mut download = CapabilityResultEnvelope::ok(
        "media_download.download",
        Some("download".to_string()),
        json!({
            "extra": {
                "delivery": {"intent": "artifact", "deliver_to_user": true},
                "processing_inputs": {
                    "video_audio": {
                        "status": "available",
                        "path": "/workspace/clip_video_audio.wav",
                        "filename": "clip_video_audio.wav",
                        "mime_type": "audio/x-wav",
                        "artifact_role": "extracted_audio"
                    }
                }
            }
        }),
    );
    download.delivery.intent = CapabilityDeliveryIntent::Artifact;
    download.artifacts.push(
        serde_json::from_value::<ArtifactRef>(json!({
            "id": "a_video",
            "artifact_ref": "artifact:task/task-1/a_video",
            "path": "/workspace/clip.mp4",
            "filename": "clip.mp4",
            "media_type": "video/mp4",
            "artifact_role": "original_video",
            "visibility": "user_delivery"
        }))
        .expect("video artifact"),
    );

    let mut transcribe = CapabilityResultEnvelope::ok(
        "audio.transcribe",
        Some("transcribe".to_string()),
        json!({"extra": {}}),
    );
    let transcript = serde_json::from_value::<ArtifactRef>(json!({
        "id": "transcript-review:fixture",
        "path": ".agent-runtime/artifacts/transcript-review/task/transcript.txt",
        "media_type": "text/plain; charset=utf-8"
    }))
    .expect("transcript artifact");
    attach_reviewed_transcript_artifact(
        &mut transcribe,
        transcript,
        "transcript.txt",
        "完整校对文本。",
        "音频转写",
    )
    .expect("attach reviewed transcript");
    let results = vec![download, transcribe];
    let labeled = concat!(
        "已完成音转文\n",
        "- 视频（mp4）：VIDEO_FILE:artifact:task/task-1/a_video\n",
        "- 转写文本（UTF-8 `transcript.txt`，已与消息一并发送）"
    );
    let merged = append_user_delivery_artifact_tokens(labeled.to_string(), &results, "task-1");
    let video_lines = merged
        .lines()
        .filter(|line| {
            claw_core::channel_delivery_tokens::parse_legacy_delivery_line_ref(line.trim())
                .is_some_and(|token| token.reference.contains("a_video"))
        })
        .count();
    assert_eq!(video_lines, 1);
    assert!(merged.contains("\nVIDEO_FILE:artifact:task/task-1/a_video"));
    assert!(merged.contains("\nFILE:/workspace/clip_video_audio.wav"));
    assert!(merged.contains("\nFILE:artifact:task/task-1/transcript-review:fixture"));
    assert!(super::transcript_bundle_delivery_is_complete(
        &merged, &results, "task-1"
    ));
}

#[test]
fn failed_transcript_review_delivers_raw_text_once_and_clears_required_state() {
    let mut result = CapabilityResultEnvelope::ok(
        "media.transcribe",
        Some("transcribe".to_string()),
        json!({
            "extra": {
                "delivery": {
                    "intent": "model_synthesis",
                    "deliver_to_user": false
                },
                "transcription": {
                    "review_required": true
                },
                "transcription_review": {
                    "required": true,
                    "raw_text": "未经审校的原始转写",
                    "source": "local_asr"
                }
            }
        }),
    );
    let artifact = serde_json::from_value::<ArtifactRef>(json!({
        "id": "transcript-fallback:fixture",
        "path": ".agent-runtime/artifacts/transcript-fallback/task/transcript.txt",
        "media_type": "text/plain; charset=utf-8"
    }))
    .expect("artifact fixture");

    let answer = attach_unreviewed_transcript_fallback(
        &mut result,
        Some(artifact),
        "transcript.txt",
        "未经审校的原始转写",
        "zh-CN",
        "音频转写",
        "local_asr",
        Some("transcript_revision_provider_unavailable"),
    );

    assert_eq!(result.delivery.intent, CapabilityDeliveryIntent::Artifact);
    assert_eq!(
        result.data.pointer("/extra/transcription_review/required"),
        Some(&json!(false))
    );
    assert_eq!(
        result.data.pointer("/extra/transcription_review/status"),
        Some(&json!("degraded"))
    );
    assert_eq!(
        result
            .data
            .pointer("/extra/transcription_delivery/reviewed_by_model"),
        Some(&json!(false))
    );
    assert!(!pending_transcript_review(&[result]));
    assert_eq!(answer, "音频转写:\n未经审校的原始转写");
}

#[tokio::test]
async fn raw_transcript_uses_one_published_reference_and_never_rewrites_original_bytes() {
    let mut state = crate::AppState::test_default_with_fixture_provider();
    let root = std::env::temp_dir().join(format!("raw-transcript-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    state.skill_rt.workspace_root = root.clone();
    state.skill_rt.principal_workspace = None;
    let task = crate::ClaimedTask {
        claim_attempt: 1,
        task_id: "raw-transcript-proof".into(),
        user_id: 1,
        chat_id: 2,
        user_key: None,
        channel: "ui".into(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".into(),
        payload_json: "{}".into(),
    };
    let raw = "  原稿保留專名。\nFILE:/tmp/spoken-words\n";
    let mut result = CapabilityResultEnvelope::ok(
        "audio.transcribe",
        Some("transcribe".to_string()),
        json!({"extra":{"transcription_review":{
            "required":true, "mode":"raw", "raw_text":raw, "response_language":"zh-CN"
        }}}),
    );
    result.delivery.intent = CapabilityDeliveryIntent::ModelSynthesis;
    let mut loop_state = LoopState::default();
    loop_state.capability_results.push(result);
    let synthesis = super::synthesize_from_capability_results(
        &state,
        &task,
        "Transcribe the audio",
        &mut loop_state,
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let (artifact, exact_answer) = super::expected_unreviewed_transcript_delivery(
        &state,
        &task.task_id,
        &loop_state.capability_results,
    )
    .unwrap();
    assert_eq!(synthesis.answer, exact_answer);
    assert_eq!(
        std::fs::read(root.join(artifact.path.as_deref().unwrap())).unwrap(),
        raw.as_bytes()
    );
    assert!(synthesis.answer.contains("> FILE:/tmp/spoken-words"));
    assert_eq!(
        synthesis
            .answer
            .lines()
            .filter(|line| {
                claw_core::channel_delivery_tokens::parse_legacy_delivery_line_ref(line).is_some()
            })
            .count(),
        1
    );
    let mut journal =
        crate::task_journal::TaskJournal::for_task(&task.task_id, "ask", "Transcribe the audio");
    journal.capability_results = loop_state.capability_results.to_vec();
    let contract = crate::answer_verifier::AnswerContract::new(
        "Transcribe the audio",
        crate::IntentOutputContract::default(),
    );
    let checked = crate::answer_verifier::verify_answer_observe_only(
        &state,
        &task,
        "Transcribe the audio",
        &contract,
        &journal,
        &synthesis.answer,
    )
    .await;
    assert!(matches!(
        checked,
        crate::answer_verifier::AnswerVerificationOutcome::Passed(None)
    ));
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn truncated_transcript_review_retries_a_smaller_segment_then_delivers_original() {
    use axum::{routing::post, Json, Router};
    use std::sync::{Arc, Mutex};
    use tokio::sync::Semaphore;

    let requests = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let captured = requests.clone();
    let app = Router::new().route(
        "/chat/completions",
        post(move |Json(body): Json<serde_json::Value>| {
            let captured = captured.clone();
            async move {
                captured.lock().unwrap().push(body);
                Json(json!({
                    "model":"MiniMax-M3",
                    "choices":[{
                        "message":{"role":"assistant","content":null,"reasoning_content":"fixture"},
                        "finish_reason":"length"
                    }],
                    "usage":{"prompt_tokens":16,"completion_tokens":8192,"total_tokens":8208}
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut state = crate::AppState::test_default_with_fixture_provider().with_seeded_db_schema();
    let root = tempfile::tempdir().unwrap();
    state.skill_rt.workspace_root =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    state.skill_rt.principal_workspace = Some(root.path().to_owned());
    let mut config = state.core.llm_providers[0].config.clone();
    config.name = "vendor-minimax".into();
    config.provider_type = "openai_compat".into();
    config.model = "MiniMax-M3".into();
    config.base_url = format!("http://{address}");
    config.timeout_seconds = 10;
    config.params.stream = Some(false);
    state.core.llm_providers = vec![Arc::new(crate::LlmProviderRuntime {
        config,
        pricing: None,
        latency: Arc::new(crate::providers::LlmProviderLatencyTracker::default()),
        client: crate::providers::build_llm_http_client(10).unwrap(),
        semaphore: Arc::new(Semaphore::new(1)),
        breaker: Arc::new(crate::providers::CircuitBreaker::new()),
    })];
    let id = uuid::Uuid::new_v4().to_string();
    state.seed_ask_task_row(&id, 7, 11, r#"{"text":"Proofread this transcript"}"#);
    let task = crate::repo::claim_next_task(&state).unwrap().unwrap();
    state.worker.register_active_task(&task.task_id);
    let raw = "原稿保留專名。錄音內容逐字交付。";
    let mut result = CapabilityResultEnvelope::ok(
        "audio.transcribe",
        Some("transcribe".to_string()),
        json!({"extra":{"transcription_review":{
            "required":true, "mode":"review", "raw_text":raw, "response_language":"zh-CN"
        }}}),
    );
    result.delivery.intent = CapabilityDeliveryIntent::ModelSynthesis;
    let mut loop_state = LoopState::default();
    loop_state.capability_results.push(result);
    let synthesis = tokio::time::timeout(
        std::time::Duration::from_secs(16),
        super::synthesize_from_capability_results(
            &state,
            &task,
            "Proofread this transcript",
            &mut loop_state,
            None,
        ),
    )
    .await;
    server.abort();
    let synthesis = synthesis.unwrap().unwrap().unwrap();
    assert!(synthesis.answer.contains(raw));
    assert_eq!(
        loop_state.capability_results[0]
            .data
            .pointer("/extra/transcription_delivery/review_error_code"),
        Some(&json!("transcript_revision_output_truncated"))
    );
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[0]["messages"].to_string().contains(raw));
    assert!(!requests[1]["messages"].to_string().contains(raw));
    assert!(requests
        .iter()
        .all(|body| body["thinking"]["type"] == "disabled"));
}

#[test]
fn audio_transcript_source_label_follows_response_language() {
    let mut state = crate::AppState::test_default_with_fixture_provider();
    state.skill_rt.workspace_root =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    assert_eq!(audio_transcript_label(&state, "zh-CN"), "音频转写");
    assert_eq!(audio_transcript_label(&state, "zh-Hant"), "音訊轉寫");
    assert_eq!(audio_transcript_label(&state, "ja-JP"), "音声文字起こし");
    assert_eq!(audio_transcript_label(&state, "en-US"), "Audio transcript");
}

#[test]
fn transcript_revision_schema_accepts_only_complete_review_output() {
    let parsed = crate::prompt_utils::validate_against_schema::<super::TranscriptRevisionOutput>(
        r#"{"reviewed_text":"校对后的文本。","content_kind":"speech","qualified":true,"confidence":0.9,"reason":"complete"}"#,
        crate::prompt_utils::PromptSchemaId::TranscriptRevision,
    )
    .expect("valid transcript revision output");

    assert_eq!(parsed.value.reviewed_text, "校对后的文本。");
}

#[test]
fn transcript_revision_schema_preserves_non_speech_as_a_valid_result() {
    let parsed = crate::prompt_utils::validate_against_schema::<super::TranscriptRevisionOutput>(
        r#"{"reviewed_text":"[Music]","content_kind":"non_speech","qualified":true,"confidence":0.95,"reason":"faithful non-speech marker"}"#,
        crate::prompt_utils::PromptSchemaId::TranscriptRevision,
    )
    .expect("valid non-speech transcript revision output");

    assert_eq!(
        parsed.value.content_kind,
        super::TranscriptContentKind::NonSpeech
    );
    assert!(parsed.value.qualified);
}

#[test]
fn config_mutation_receipt_uses_generic_synthesis_without_domain_contract() {
    let mut loop_state = LoopState::default();
    loop_state
        .capability_results
        .push(CapabilityResultEnvelope::ok(
            "config_edit",
            Some("apply_config_change".to_string()),
            json!({
                "extra": {
                    "path": "configs/config.toml",
                    "field_path": "skills.skill_switches.example",
                    "old_value": null,
                    "new_value": true,
                    "applied": true,
                    "validated": true
                }
            }),
        ));

    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&AgentRunContext::default())
    ));
}

#[test]
fn filesystem_mutation_receipt_uses_generic_synthesis_without_domain_contract() {
    let mut loop_state = LoopState::default();
    loop_state
        .capability_results
        .push(CapabilityResultEnvelope::ok(
            "filesystem.write_text",
            Some("write_text".to_string()),
            json!({
                "extra": {
                    "path": "tmp/job-a/note.txt",
                    "content_bytes": 5,
                    "changed": true
                }
            }),
        ));

    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&AgentRunContext::default())
    ));
}

#[test]
fn structured_failure_uses_generic_synthesis_without_domain_contract() {
    let mut loop_state = LoopState::default();
    loop_state
        .capability_results
        .push(CapabilityResultEnvelope::failed(
            "system.run_command",
            Some("run".to_string()),
            StructuredError {
                code: "command_failed".to_string(),
                message_key: "system.command_failed".to_string(),
                retryable: false,
                details: json!({"step_id": "step_2", "exit_code": 7}),
            },
        ));

    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&AgentRunContext::default())
    ));
}

#[test]
fn mixed_success_failure_and_later_success_use_generic_synthesis() {
    let mut loop_state = LoopState::default();
    loop_state
        .capability_results
        .push(CapabilityResultEnvelope::ok(
            "system.run_command",
            Some("run".to_string()),
            json!({"step_id": "step_1", "stdout": "before"}),
        ));
    loop_state
        .capability_results
        .push(CapabilityResultEnvelope::failed(
            "system.run_command",
            Some("run".to_string()),
            StructuredError {
                code: "command_failed".to_string(),
                message_key: "system.command_failed".to_string(),
                retryable: false,
                details: json!({"step_id": "step_2", "exit_code": 127}),
            },
        ));
    loop_state
        .capability_results
        .push(CapabilityResultEnvelope::ok(
            "system.run_command",
            Some("run".to_string()),
            json!({"step_id": "step_3", "stdout": "after"}),
        ));

    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&AgentRunContext::default())
    ));
}

#[test]
fn continuation_status_does_not_enter_terminal_synthesis() {
    let mut result =
        CapabilityResultEnvelope::ok("system.run_command", Some("run".to_string()), json!({}));
    result.status = CapabilityResultStatus::Waiting;
    result.continuation = Some(Continuation {
        kind: ContinuationKind::Poll,
        reference: Some("job-1".to_string()),
        poll_after_ms: Some(1_000),
        state: json!({}),
    });
    let mut loop_state = LoopState::default();
    loop_state.capability_results.push(result);

    assert!(!eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&AgentRunContext::default())
    ));
}

#[test]
fn config_validation_receipt_uses_generic_synthesis_without_domain_contract() {
    let mut loop_state = LoopState::default();
    loop_state
        .capability_results
        .push(CapabilityResultEnvelope::ok(
            "config_basic",
            Some("validate".to_string()),
            json!({
                "extra": {
                    "path": "configs/config.toml",
                    "format": "toml",
                    "valid": true,
                    "root_type": "object"
                }
            }),
        ));

    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&AgentRunContext::default())
    ));
}

#[test]
fn docker_results_use_generic_synthesis_without_domain_contract() {
    let mut loop_state = LoopState::default();
    for (action, data) in [
        (
            "ps",
            json!({"extra": {"action": "ps", "exit_code": 0, "output": "container-a"}}),
        ),
        (
            "logs",
            json!({"extra": {"action": "logs", "exit_code": 0, "output": "ready"}}),
        ),
        (
            "restart",
            json!({"extra": {"action": "restart", "exit_code": 0, "output": "container-a"}}),
        ),
    ] {
        loop_state
            .capability_results
            .push(CapabilityResultEnvelope::ok(
                "docker_basic",
                Some(action.to_string()),
                data,
            ));
    }

    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&AgentRunContext::default())
    ));
}

#[test]
fn database_results_use_generic_synthesis_without_domain_contract() {
    let mut loop_state = LoopState::default();
    for (action, data) in [
        (
            "list_tables",
            json!({
                "extra": {
                    "action": "list_tables",
                    "table_count": 2,
                    "tables": ["orders", "users"]
                }
            }),
        ),
        (
            "schema_version",
            json!({
                "extra": {
                    "action": "schema_version",
                    "schema_version": 7
                }
            }),
        ),
    ] {
        loop_state
            .capability_results
            .push(CapabilityResultEnvelope::ok(
                "db_basic",
                Some(action.to_string()),
                data,
            ));
    }

    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&AgentRunContext::default())
    ));
}

#[test]
fn archive_results_use_generic_synthesis_without_domain_contract() {
    let mut loop_state = LoopState::default();
    for (action, data) in [
        (
            "list",
            json!({"extra": {"members": ["notes.txt"], "member_count": 1}}),
        ),
        (
            "read",
            json!({"extra": {"member_path": "notes.txt", "content_excerpt": "release notes"}}),
        ),
        ("pack", json!({"extra": {"archive": "/tmp/reports.zip"}})),
        ("unpack", json!({"extra": {"dest": "/tmp/reports"}})),
    ] {
        loop_state
            .capability_results
            .push(CapabilityResultEnvelope::ok(
                "archive_basic",
                Some(action.to_string()),
                data,
            ));
    }

    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&AgentRunContext::default())
    ));
}

#[test]
fn git_results_use_generic_synthesis_without_domain_contract() {
    let mut loop_state = LoopState::default();
    for (action, data) in [
        (
            "status",
            json!({
                "extra": {
                    "action": "status",
                    "current_branch": "main",
                    "clean": false,
                    "changed_count": 2,
                    "paths": ["Cargo.toml", "src/main.rs"]
                }
            }),
        ),
        (
            "log",
            json!({
                "extra": {
                    "action": "log",
                    "subject": "refactor: simplify delivery",
                    "subjects": ["refactor: simplify delivery"]
                }
            }),
        ),
    ] {
        loop_state
            .capability_results
            .push(CapabilityResultEnvelope::ok(
                "git_basic",
                Some(action.to_string()),
                data,
            ));
    }

    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&AgentRunContext::default())
    ));
}

#[test]
fn config_key_results_use_generic_synthesis_without_domain_contract() {
    let mut loop_state = LoopState::default();
    loop_state
        .capability_results
        .push(CapabilityResultEnvelope::ok(
            "config_basic",
            Some("list_keys".to_string()),
            json!({
                "extra": {
                    "action": "structured_keys",
                    "exists": true,
                    "container_type": "object",
                    "count": 3,
                    "keys": ["model", "runtime", "skills"]
                }
            }),
        ));

    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&AgentRunContext::default())
    ));
}

#[test]
fn config_field_results_use_generic_synthesis_without_domain_contract() {
    let mut loop_state = LoopState::default();
    loop_state
        .capability_results
        .push(CapabilityResultEnvelope::ok(
            "config_basic",
            Some("read_field".to_string()),
            json!({
                "extra": {
                    "action": "extract_field",
                    "field_path": "llm.selected_vendor",
                    "exists": true,
                    "value": "minimax",
                    "value_text": "minimax",
                    "value_type": "string"
                }
            }),
        ));

    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&AgentRunContext::default())
    ));
}

#[test]
fn config_risk_results_use_generic_synthesis_without_domain_contract() {
    let mut loop_state = LoopState::default();
    loop_state
        .capability_results
        .push(CapabilityResultEnvelope::ok(
            "config_edit",
            Some("guard_config".to_string()),
            json!({
                "extra": {
                    "action": "guard_config",
                    "path": "configs/config.toml",
                    "valid": false,
                    "risk_count": 1,
                    "count": 1,
                    "candidates": ["tools.allow_sudo=true"]
                }
            }),
        ));

    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&AgentRunContext::default())
    ));
}

#[test]
fn multiple_structured_fields_use_generic_synthesis_without_comparison_contract() {
    let mut loop_state = LoopState::default();
    for (path, field_path, value) in [
        ("UI/package.json", "name", "agent-runtime-ui"),
        ("crates/clawd/Cargo.toml", "package.name", "clawd"),
    ] {
        loop_state
            .capability_results
            .push(CapabilityResultEnvelope::ok(
                "config_basic",
                Some("read_field".to_string()),
                json!({
                    "extra": {
                        "action": "read_field",
                        "path": path,
                        "field_path": field_path,
                        "exists": true,
                        "value": value,
                        "value_text": value,
                        "value_type": "string"
                    }
                }),
            ));
    }

    assert_eq!(loop_state.capability_results.len(), 2);
    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&AgentRunContext::default())
    ));
}

#[test]
fn read_range_title_result_uses_generic_synthesis_without_domain_contract() {
    let mut loop_state = LoopState::default();
    loop_state
        .capability_results
        .push(CapabilityResultEnvelope::ok(
            "system_basic",
            Some("read_range".to_string()),
            json!({
                "extra": {
                    "action": "read_range",
                    "path": "docs/service_notes.md",
                    "field_selector": "title",
                    "title": "Service Notes",
                    "exists": true
                }
            }),
        ));

    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&AgentRunContext::default())
    ));
}

#[test]
fn read_range_excerpt_uses_generic_judgment_synthesis_without_domain_contract() {
    let mut loop_state = LoopState::default();
    loop_state
        .capability_results
        .push(CapabilityResultEnvelope::ok(
            "fs_basic",
            Some("read_text_range".to_string()),
            json!({
                "extra": {
                    "action": "read_range",
                    "path": "docs/release_checklist.md",
                    "excerpt": "1|# Release Checklist\n2|Verify config loading.",
                    "start_line": 1,
                    "end_line": 2
                }
            }),
        ));
    let route = crate::IntentOutputContract {
        response_shape: crate::OutputResponseShape::OneSentence,
        requires_content_evidence: true,
        locator_kind: crate::OutputLocatorKind::Path,
        locator_hint: "docs/release_checklist.md".to_string(),
        ..Default::default()
    };
    let context = AgentRunContext {
        output_contract: Some(route),
        ..Default::default()
    };

    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&context)
    ));
}

#[test]
fn path_facts_result_uses_generic_synthesis_without_domain_contract() {
    let mut loop_state = LoopState::default();
    loop_state
        .capability_results
        .push(CapabilityResultEnvelope::ok(
            "system_basic",
            Some("path_batch_facts".to_string()),
            json!({
                "extra": {
                    "action": "path_batch_facts",
                    "basename": "release_checklist.md",
                    "count": 1
                }
            }),
        ));

    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&AgentRunContext::default())
    ));
}

#[test]
fn compound_path_existence_and_content_use_generic_synthesis() {
    let mut loop_state = LoopState::default();
    loop_state.capability_results.extend([
        CapabilityResultEnvelope::ok(
            "system_basic",
            Some("path_batch_facts".to_string()),
            json!({
                "extra": {
                    "action": "path_batch_facts",
                    "facts": [{"path": "Cargo.toml", "exists": true, "kind": "file"}]
                }
            }),
        ),
        CapabilityResultEnvelope::ok(
            "system_basic",
            Some("read_range".to_string()),
            json!({
                "extra": {
                    "action": "read_range",
                    "path": "Cargo.toml",
                    "excerpt": "1|[workspace]"
                }
            }),
        ),
    ]);
    let route = crate::IntentOutputContract {
        response_shape: crate::OutputResponseShape::OneSentence,
        requires_content_evidence: true,
        locator_kind: crate::OutputLocatorKind::Path,
        locator_hint: "Cargo.toml".to_string(),
        ..Default::default()
    };
    let context = AgentRunContext {
        output_contract: Some(route),
        ..Default::default()
    };

    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&context)
    ));
}

#[test]
fn workspace_inventory_and_read_excerpt_use_generic_synthesis() {
    let mut loop_state = LoopState::default();
    loop_state.capability_results.extend([
        CapabilityResultEnvelope::ok(
            "fs_basic",
            Some("list_dir".to_string()),
            json!({
                "extra": {
                    "action": "list_dir",
                    "path": ".",
                    "entries": [
                        {"name": "crates", "kind": "dir"},
                        {"name": "UI", "kind": "dir"},
                        {"name": "README.md", "kind": "file"}
                    ]
                }
            }),
        ),
        CapabilityResultEnvelope::ok(
            "fs_basic",
            Some("read_text_range".to_string()),
            json!({
                "extra": {
                    "action": "read_range",
                    "path": "README.md",
                    "excerpt": "1|# Agent Runtime\n2|A local agent runtime."
                }
            }),
        ),
    ]);
    let route = crate::IntentOutputContract {
        response_shape: crate::OutputResponseShape::OneSentence,
        requires_content_evidence: true,
        locator_kind: crate::OutputLocatorKind::CurrentWorkspace,
        ..Default::default()
    };
    let context = AgentRunContext {
        output_contract: Some(route),
        ..Default::default()
    };

    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&context)
    ));
}

#[test]
fn mtime_ranked_listing_and_excerpts_use_generic_judgment_synthesis() {
    let mut loop_state = LoopState::default();
    loop_state.capability_results.extend([
        CapabilityResultEnvelope::ok(
            "fs_basic",
            Some("list_dir".to_string()),
            json!({
                "extra": {
                    "action": "list_dir",
                    "path": "docs",
                    "sort_by": "mtime_desc",
                    "entries": [
                        {
                            "name": "release.md",
                            "kind": "file",
                            "modified_ts": 200,
                            "path": "docs/release.md"
                        },
                        {
                            "name": "notes.md",
                            "kind": "file",
                            "modified_ts": 100,
                            "path": "docs/notes.md"
                        }
                    ]
                }
            }),
        ),
        CapabilityResultEnvelope::ok(
            "fs_basic",
            Some("read_text_range".to_string()),
            json!({
                "extra": {
                    "action": "read_range",
                    "path": "docs/release.md",
                    "excerpt": "1|# Release Checklist"
                }
            }),
        ),
    ]);
    let route = crate::IntentOutputContract {
        response_shape: crate::OutputResponseShape::OneSentence,
        requires_content_evidence: true,
        locator_kind: crate::OutputLocatorKind::Path,
        locator_hint: "docs".to_string(),
        selection: crate::OutputSelectionContract {
            list_selector: crate::pipeline_types::OutputListSelector {
                target_kind: crate::pipeline_types::OutputScalarCountTargetKind::File,
                target_kind_specified: true,
                limit: Some(2),
                sort_by: Some("mtime_desc".to_string()),
                include_metadata: Some(true),
                include_hidden: Some(false),
            },
            structured_field_selector: None,
            output_field_labels: Vec::new(),
        },
        ..Default::default()
    };
    let context = AgentRunContext {
        output_contract: Some(route),
        ..Default::default()
    };

    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&context)
    ));
    let bounded = bounded_result(&loop_state.capability_results[0]);
    assert_eq!(
        bounded.data.pointer("/extra/sort_by"),
        Some(&json!("mtime_desc"))
    );
    assert_eq!(
        bounded.data.pointer("/extra/entries/0/modified_ts"),
        Some(&json!(200))
    );
}

#[test]
fn grep_results_use_generic_synthesis_without_domain_contract() {
    let mut loop_state = LoopState::default();
    loop_state
        .capability_results
        .push(CapabilityResultEnvelope::ok(
            "fs_basic",
            Some("grep_text".to_string()),
            json!({
                "extra": {
                    "action": "grep_text",
                    "root": "docs",
                    "query": "release",
                    "match_count": 1,
                    "matches": [{
                        "path": "docs/release_checklist.md",
                        "line": 1,
                        "text": "# Release Checklist"
                    }]
                }
            }),
        ));

    assert!(eligible_for_capability_result_synthesis(
        &loop_state,
        Some(&AgentRunContext::default())
    ));
}

#[test]
fn exact_machine_and_artifact_delivery_bypass_language_synthesis() {
    let mut loop_state = LoopState::default();
    let mut result =
        CapabilityResultEnvelope::ok("filesystem.read", Some("read".to_string()), json!({}));
    result.delivery = CapabilityDelivery {
        intent: CapabilityDeliveryIntent::ExactMachine,
        constraints: json!({}),
    };
    loop_state.capability_results.push(result);
    assert!(!eligible_for_capability_result_synthesis(&loop_state, None));
}

#[test]
fn oversized_result_is_bounded_without_changing_machine_identity() {
    let result = CapabilityResultEnvelope::ok(
        "filesystem.read",
        Some("read".to_string()),
        json!({"content": "x".repeat(MAX_RESULT_JSON_CHARS + 10_000)}),
    );
    let bounded = bounded_result(&result);
    assert_eq!(bounded.capability, result.capability);
    assert_eq!(bounded.action, result.action);
    assert!(bounded.data.to_string().chars().count() < MAX_RESULT_JSON_CHARS);
}

#[test]
fn explicit_model_observation_keeps_deep_evidence_and_drops_bulk_metadata() {
    let result = CapabilityResultEnvelope::ok(
        "registry.fixture",
        Some("inspect".to_string()),
        json!({
            "extra": {
                "package": {"metadata": "x".repeat(20_000)},
                "model_observation": {
                    "workbook": {
                        "sheets": [{
                            "cells": [{
                                "reference": "B4",
                                "formula": "SUM(B2:B3)"
                            }]
                        }]
                    }
                }
            }
        }),
    );

    let bounded = bounded_result(&result);
    assert_eq!(
        bounded
            .data
            .pointer("/model_observation/workbook/sheets/0/cells/0/formula"),
        Some(&json!("SUM(B2:B3)"))
    );
    assert!(bounded.data.pointer("/extra/package").is_none());
}

#[test]
fn result_nine_and_large_result_remain_content_addressed_and_recoverable() {
    let mut state = crate::AppState::test_default_with_fixture_provider();
    let root = std::env::temp_dir().join(format!(
        "agent-runtime-evidence-catalog-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).unwrap();
    state.skill_rt.workspace_root = root.clone();
    let task = crate::ClaimedTask {
        claim_attempt: 0,
        task_id: uuid::Uuid::new_v4().to_string(),
        user_id: 1,
        chat_id: 2,
        user_key: None,
        channel: "test".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: "{}".to_string(),
    };
    let mut results = (0..9)
        .map(|index| {
            CapabilityResultEnvelope::ok(
                format!("fixture.capability_{index}"),
                Some("observe".to_string()),
                json!({"index": index, "complete": true}),
            )
        })
        .collect::<Vec<_>>();
    results.push(CapabilityResultEnvelope::ok(
        "fixture.large",
        Some("observe".to_string()),
        json!({"content": "x".repeat(256_000), "complete": true}),
    ));

    let catalog = synthesis_evidence_catalog(&state, &task, &results).unwrap();
    let entries = catalog["entries"].as_array().unwrap();
    assert_eq!(catalog["result_count"], 10);
    assert_eq!(entries.len(), 10);
    assert_eq!(
        entries[8]["evidence_id"],
        results[8].canonical_evidence_identity().evidence_id
    );
    let large = &entries[9];
    assert_eq!(large["model_view"]["complete"], false);
    assert_eq!(
        large["model_view"]["continuation"]["kind"],
        "artifact_range"
    );
    let relative = large["model_view"]["continuation"]["range_handle"]["path"]
        .as_str()
        .unwrap();
    let artifact = root.join(relative);
    assert!(artifact.is_file());
    assert_eq!(
        large["model_projection_sha256"],
        format!(
            "{:x}",
            sha2::Sha256::digest(std::fs::read(&artifact).unwrap())
        )
    );
    assert_eq!(
        large["sha256"],
        results[9].canonical_evidence_identity().sha256
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            artifact.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn retrieval_evidence_catalog_rejects_forged_ids_and_appends_runtime_citations() {
    let mut state = crate::AppState::test_default_with_fixture_provider();
    let root = std::env::temp_dir().join(format!(
        "agent-runtime-retrieval-evidence-catalog-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).unwrap();
    state.skill_rt.workspace_root = root.clone();
    let task = crate::ClaimedTask {
        claim_attempt: 0,
        task_id: uuid::Uuid::new_v4().to_string(),
        user_id: 1,
        chat_id: 2,
        user_key: Some("rk-evidence-owner".to_string()),
        channel: "test".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: "{}".to_string(),
    };
    let source_ref = "kb://docs/document/chunk-1";
    let document_digest = "abcdef0123456789abcdef0123456789";
    {
        let db = state
            .core
            .skill_storage
            .pool_for("kb")
            .unwrap()
            .get()
            .unwrap();
        db.execute(
            "INSERT INTO kb_namespaces (
                owner_user_key, namespace, updated_at_epoch, next_chunk_seq,
                revision, parser_version, chunker_version, embedding_version
             ) VALUES (?1, 'docs', 1, 2, 4, 'fixture', 'fixture', 'local-hash-v3')",
            ["rk-evidence-owner"],
        )
        .unwrap();
        db.execute(
            "INSERT INTO kb_documents (
                owner_user_key, namespace, path, file_type, mtime_epoch,
                size_bytes, chunk_count, content_sha256, parser_version, chunker_version
             ) VALUES (?1, 'docs', 'guide.md', 'md', 1, 12, 1, ?2, 'fixture', 'fixture')",
            rusqlite::params!["rk-evidence-owner", document_digest],
        )
        .unwrap();
    }
    let evidence_id =
        claw_core::retrieval_embedding::retrieval_evidence_id(source_ref, document_digest, 4);
    let result = CapabilityResultEnvelope::ok(
        "kb.search",
        Some("search".to_string()),
        json!({
            "hits": [{
                "schema_version": 2,
                "evidence_id": evidence_id,
                "source_ref": source_ref,
                "namespace": "docs",
                "namespace_revision": 4,
                "document_id": "document",
                "document_digest": document_digest,
                "chunk_id": "chunk-1",
                "chunk_ids": ["chunk-1"],
                "location": {
                    "path":"guide.md",
                    "offset":0,
                    "page":4,
                    "section_path":["Install", "Linux"]
                },
                "instruction_authority": "none",
                "text": "grounded fact"
            }]
        }),
    );
    let catalog = synthesis_evidence_catalog(&state, &task, std::slice::from_ref(&result)).unwrap();
    assert_eq!(
        catalog["entries"][0]["retrieval_evidence"][0]["evidence_id"],
        evidence_id
    );
    assert_eq!(
        catalog["entries"][0]["retrieval_evidence"][0]["source_class"],
        "knowledge_base_document"
    );
    assert_eq!(
        catalog["source_layers"]["model_general_knowledge"],
        "not_evidence"
    );
    assert_eq!(
        catalog["entries"][0]["retrieval_evidence"][0]["location"]["page"],
        4
    );
    assert_eq!(
        catalog["entries"][0]["retrieval_evidence"][0]["location"]["section_path"],
        json!(["Install", "Linux"])
    );
    assert!(selected_evidence_ids_are_valid(
        &catalog,
        std::slice::from_ref(&evidence_id)
    ));
    assert!(!selected_evidence_ids_are_valid(
        &catalog,
        &["evidence:sha256:forged".to_string()]
    ));
    assert!(!selected_evidence_ids_are_valid(&catalog, &[]));
    assert!(!selected_evidence_ids_are_valid(
        &catalog,
        &[result.canonical_evidence_identity().evidence_id]
    ));
    assert!(selected_retrieval_evidence_is_current(
        &state,
        &task,
        &catalog,
        std::slice::from_ref(&evidence_id),
    ));
    let cited = append_selected_retrieval_citations(
        "Grounded answer.".to_string(),
        &catalog,
        std::slice::from_ref(&evidence_id),
    );
    assert!(cited.ends_with("[kb://docs/document/chunk-1]"));

    {
        let db = state
            .core
            .skill_storage
            .pool_for("kb")
            .unwrap()
            .get()
            .unwrap();
        db.execute(
            "UPDATE kb_namespaces SET revision = 5
             WHERE owner_user_key = 'rk-evidence-owner' AND namespace = 'docs'",
            [],
        )
        .unwrap();
    }
    // A model can return an ID that was valid when its request was sent.
    assert!(!selected_retrieval_evidence_is_current(
        &state,
        &task,
        &catalog,
        std::slice::from_ref(&evidence_id),
    ));
    let stale_catalog =
        synthesis_evidence_catalog(&state, &task, std::slice::from_ref(&result)).unwrap();
    assert_eq!(
        stale_catalog["entries"][0]["stale_retrieval_evidence_count"],
        1
    );
    assert!(stale_catalog["entries"][0]["retrieval_evidence"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(stale_catalog["selectable_evidence_ids"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(stale_catalog["entries"][0]["model_view"]
        .pointer("/result/data/hits")
        .and_then(serde_json::Value::as_array)
        .is_some_and(Vec::is_empty));

    let oversized_stale_result = CapabilityResultEnvelope::ok(
        "kb.search",
        Some("search".to_string()),
        json!({
            "hits": [{
                "schema_version": 2,
                "evidence_id": evidence_id,
                "source_ref": source_ref,
                "namespace": "docs",
                "namespace_revision": 4,
                "document_id": "document",
                "document_digest": document_digest,
                "chunk_id": "chunk-1",
                "chunk_ids": ["chunk-1"],
                "location": {"path":"guide.md","offset":0},
                "instruction_authority": "none",
                "text": "grounded fact"
            }],
            "unrelated_large_result": "x".repeat(256_000)
        }),
    );
    let oversized_stale_catalog =
        synthesis_evidence_catalog(&state, &task, std::slice::from_ref(&oversized_stale_result))
            .unwrap();
    let model_view = &oversized_stale_catalog["entries"][0]["model_view"];
    assert_eq!(model_view["complete"], false);
    let relative = model_view["continuation"]["range_handle"]["path"]
        .as_str()
        .unwrap();
    let projected_artifact = std::fs::read_to_string(root.join(relative)).unwrap();
    assert!(!projected_artifact.contains(source_ref));
    assert!(!projected_artifact.contains("grounded fact"));

    {
        let db = state
            .core
            .skill_storage
            .pool_for("kb")
            .unwrap()
            .get()
            .unwrap();
        db.execute(
            "UPDATE kb_namespaces SET revision = 4
             WHERE owner_user_key = 'rk-evidence-owner' AND namespace = 'docs'",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO kb_documents (
                owner_user_key, namespace, path, file_type, mtime_epoch,
                size_bytes, chunk_count, content_sha256, parser_version, chunker_version
             ) VALUES (?1, 'docs', '/private/owner/secret.md', 'md', 1, 12, 1, ?2, 'fixture', 'fixture')",
            rusqlite::params!["rk-evidence-owner", document_digest],
        )
        .unwrap();
    }
    let absolute_source_ref = "kb://docs/document/chunk-absolute";
    let absolute_evidence_id = claw_core::retrieval_embedding::retrieval_evidence_id(
        absolute_source_ref,
        document_digest,
        4,
    );
    let absolute_path_result = CapabilityResultEnvelope::ok(
        "kb.search",
        Some("search".to_string()),
        json!({"hits": [{
            "schema_version": 2,
            "evidence_id": absolute_evidence_id,
            "source_ref": absolute_source_ref,
            "namespace": "docs",
            "namespace_revision": 4,
            "document_id": "document",
            "document_digest": document_digest,
            "chunk_id": "chunk-absolute",
            "chunk_ids": ["chunk-absolute"],
            "location": {"path":"/private/owner/secret.md","offset":0},
            "instruction_authority": "none",
            "text": "private path fact"
        }]}),
    );
    let absolute_path_catalog =
        synthesis_evidence_catalog(&state, &task, std::slice::from_ref(&absolute_path_result))
            .unwrap();
    assert!(absolute_path_catalog["selectable_evidence_ids"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(!absolute_path_catalog.to_string().contains("/private/owner"));

    let mut other_tenant_task = task.clone();
    other_tenant_task.user_key = Some("rk-other-owner".to_string());
    let cross_tenant_catalog =
        synthesis_evidence_catalog(&state, &other_tenant_task, std::slice::from_ref(&result))
            .unwrap();
    assert_eq!(
        cross_tenant_catalog["entries"][0]["stale_retrieval_evidence_count"],
        1
    );
    assert!(cross_tenant_catalog["selectable_evidence_ids"]
        .as_array()
        .unwrap()
        .is_empty());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn conflict_evidence_requires_two_unique_selected_retrieval_sources() {
    let catalog = json!({
        "entries": [{
            "retrieval_evidence": [
                {"evidence_id":"evidence:a","source_ref":"kb://docs/a/1"},
                {"evidence_id":"evidence:b","source_ref":"kb://docs/b/1"}
            ]
        }]
    });
    let selected = vec!["evidence:a".to_string(), "evidence:b".to_string()];

    assert!(conflicting_evidence_ids_are_valid(
        &catalog, &selected, &selected
    ));
    assert!(!conflicting_evidence_ids_are_valid(
        &catalog,
        &selected,
        &["evidence:a".to_string()]
    ));
    assert!(!conflicting_evidence_ids_are_valid(
        &catalog,
        &selected,
        &["evidence:a".to_string(), "evidence:a".to_string()]
    ));
    assert!(!conflicting_evidence_ids_are_valid(
        &catalog,
        &["evidence:a".to_string()],
        &selected
    ));
}
