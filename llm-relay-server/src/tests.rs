use std::sync::Arc;

use chrono::Utc;
use p256::ecdsa::{signature::hazmat::PrehashSigner, Signature, SigningKey};
use serde_json::json;
use sha2::{Digest, Sha256};
use tempfile::tempdir;

use crate::{
    checked_upstream_response_size,
    config::{ModelProvider, RelayConfig, StoreConfig},
    openai::ChatCompletionRequest,
    quota::QuotaLimits,
    rewrite_sse_line,
    store::{IssuedKey, RelayStore, StoreError},
    AttemptSettlement,
};

const TEST_PEPPER: &str = "test-only-pepper-with-at-least-thirty-two-bytes";

#[test]
fn unlimited_enrollment_preserves_proof_quota_and_revocation() {
    use crate::config::auto_device_limit;
    assert_eq!(auto_device_limit("0").unwrap(), Some(0));
    assert_eq!(auto_device_limit("23").unwrap(), Some(23));
    let limit = auto_device_limit("unlimited").unwrap();
    assert_eq!(limit, None);
    for invalid in ["", "-1", "4294967296", "unlimted"] {
        assert!(auto_device_limit(invalid).is_err());
    }
    let directory = tempdir().unwrap();
    let store = RelayStore::open(&directory.path().join("devices.db"), TEST_PEPPER).unwrap();
    for n in 1..=12 {
        let device = format!("{n:0128x}");
        let task = store.begin_enrollment(&device, limit, 100).unwrap();
        assert!(store.requires_android_proof(&device).unwrap());
        assert!(store
            .complete_enrollment(&task.challenge_id, &device, false)
            .is_err());
        let issued = store
            .complete_enrollment(&task.challenge_id, &device, true)
            .unwrap();
        assert_eq!(issued.daily_request_limit, 100);
        let key = store.authenticate(&issued.token).unwrap();
        assert!(key.android_verified);
        assert!(key.require_scope("chat.completions").is_ok());
        assert!(key.require_scope("usage.admin.write").is_err());
        assert!(store.revoke_device(&device).unwrap());
        assert!(matches!(
            store.begin_enrollment(&device, limit, 100),
            Err(StoreError::DeviceBlocked)
        ));
    }
    assert_eq!(
        store.admin_allowlist_page(1, 20, "revoked").unwrap().total,
        12
    );
}

#[cfg(unix)]
#[tokio::test]
async fn automatic_setup_is_signed_bounded_and_revocable() {
    use crate::{
        quota::MinuteRateLimiter, request_device_key, update_device_block, verify_device_key,
        AppState, BlockRequest, DeviceKeyRequest, DeviceKeyVerifyRequest,
    };
    use axum::{
        extract::{Path, State},
        http::HeaderMap,
        Json,
    };
    let directory = tempdir().unwrap();
    let db = directory.path().join("devices.db");
    let store = Arc::new(RelayStore::open(&db, TEST_PEPPER).unwrap());
    let mut config = test_config();
    config.auto_device_limit = Some(1);
    config.verifier_socket = directory.path().join("verifier.sock");
    let listener = tokio::net::UnixListener::bind(&config.verifier_socket).unwrap();
    let verifier = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for _ in 0..2 {
            let (mut conn, _) = listener.accept().await.unwrap();
            let mut data = Vec::new();
            conn.read_to_end(&mut data).await.unwrap();
            let input: serde_json::Value = serde_json::from_slice(&data).unwrap();
            assert_eq!(input["purpose"], "llm");
            assert_eq!(
                input["nonce"],
                hex::encode(Sha256::digest(
                    input["challenge"].as_str().unwrap().as_bytes()
                ))
            );
            conn.write_all(b"OK\n").await.unwrap();
        }
    });
    let state = AppState {
        config: Arc::new(config),
        http: reqwest::Client::new(),
        store: store.clone(),
        minute_rate: Arc::new(MinuteRateLimiter::new(100)),
        inflight: Arc::new(tokio::sync::Semaphore::new(1)),
    };
    let key = SigningKey::from_slice(&[41u8; 32]).unwrap();
    let device = hex::encode(&key.verifying_key().to_sec1_point(false).as_bytes()[1..]);
    let request = || {
        request_device_key(
            State(state.clone()),
            Json(DeviceKeyRequest {
                device_pubkey: device.clone(),
                auto_configure: true,
            }),
        )
    };
    let verify = |id: &str, signature: String| {
        verify_device_key(
            State(state.clone()),
            Json(DeviceKeyVerifyRequest {
                device_pubkey: device.clone(),
                challenge_id: id.to_owned(),
                signature,
                android_proof: Some(crate::android_proof::Proof {
                    chain: vec!["cert".to_string(); 3],
                    signature: "mock".to_string(),
                }),
            }),
        )
    };
    let sign = |challenge: &str| {
        let signature: Signature = key
            .sign_prehash(&Sha256::digest(challenge.as_bytes()))
            .unwrap();
        hex::encode(signature.to_bytes())
    };
    assert!(matches!(
        store.create_enrollment_challenge(&device),
        Err(StoreError::DeviceNotAllowed)
    ));
    let Json(first) = request().await.unwrap();
    let id = first["data"]["challenge_id"].as_str().unwrap();
    let signature = sign(first["data"]["challenge"].as_str().unwrap());
    assert!(verify(id, "00".repeat(64)).await.is_err());
    assert_eq!(store.admin_allowlist_page(1, 20, "all").unwrap().total, 0);
    assert!(first["data"]["android_nonce"].is_string());
    let missing = verify_device_key(
        State(state.clone()),
        Json(DeviceKeyVerifyRequest {
            device_pubkey: device.clone(),
            challenge_id: id.to_owned(),
            signature: signature.clone(),
            android_proof: None,
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(missing.code, "android_proof_rejected");
    assert_eq!(store.admin_allowlist_page(1, 20, "all").unwrap().total, 0);
    let Json(issued) = verify(id, signature.clone()).await.unwrap();
    assert!(verify(id, signature).await.is_err());
    let token = issued["data"]["token"].as_str().unwrap();
    let client = store.authenticate(token).unwrap();
    assert!(client.require_scope("chat.completions").is_ok());
    assert!(client.require_scope("usage.admin.write").is_err());
    assert!(client.require_inference_scope().is_err());
    assert_eq!(
        store
            .admin_allowlist_page(1, 20, "enabled")
            .unwrap()
            .enrolled_total,
        1
    );
    let other = "a1".repeat(64);
    let occupied = store.begin_enrollment(&other, Some(1), 100).unwrap();
    assert!(matches!(
        store.complete_enrollment(&occupied.challenge_id, &other, true),
        Err(StoreError::EnrollmentCapacity)
    ));
    let admin = store.issue_admin_key("operator").unwrap();
    store
        .update_daily_request_limit(&admin.key_id, &device, 5)
        .unwrap();
    store.reserve_attempt(&client, "first", 5, 100, 2).unwrap();
    store.settle_attempt("first", true, 3).unwrap();
    let toggle = |token: &str, blocked: bool| {
        let mut headers = HeaderMap::new();
        headers.insert("authorization", format!("Bearer {token}").parse().unwrap());
        update_device_block(
            State(state.clone()),
            headers,
            Path(device.clone()),
            Json(BlockRequest { blocked }),
        )
    };
    assert!(toggle(token, true).await.is_err());
    let Json(pending) = request().await.unwrap();
    assert_eq!(
        toggle(&admin.token, true).await.unwrap().0["data"]["changed"],
        true
    );
    assert_eq!(
        toggle(&admin.token, true).await.unwrap().0["data"]["changed"],
        false
    );
    assert!(matches!(
        store.authenticate(token),
        Err(StoreError::KeyDisabled)
    ));
    assert!(matches!(
        store.reserve_attempt(&client, "rejected", 5, 100, 2),
        Err(StoreError::KeyDisabled)
    ));
    assert_eq!(request().await.unwrap_err().code, "device_blocked");
    assert_eq!(
        store.admin_allowlist_page(1, 20, "revoked").unwrap().total,
        1
    );
    assert!(matches!(
        RelayStore::open(&db, TEST_PEPPER)
            .unwrap()
            .begin_enrollment(&device, Some(1), 100),
        Err(StoreError::DeviceBlocked)
    ));
    assert!(toggle(&admin.token, false).await.is_ok());
    assert!(store.authenticate(token).is_err());
    assert!(verify(
        pending["data"]["challenge_id"].as_str().unwrap(),
        sign(pending["data"]["challenge"].as_str().unwrap())
    )
    .await
    .is_err());
    let Json(fresh) = request_device_key(
        State(state.clone()),
        Json(DeviceKeyRequest {
            device_pubkey: device.clone(),
            auto_configure: false,
        }),
    )
    .await
    .unwrap();
    assert!(fresh["data"]["android_nonce"].is_string());
    let Json(response) = verify(
        fresh["data"]["challenge_id"].as_str().unwrap(),
        sign(fresh["data"]["challenge"].as_str().unwrap()),
    )
    .await
    .unwrap();
    let renewed = store
        .authenticate(response["data"]["token"].as_str().unwrap())
        .unwrap();
    verifier.await.unwrap();
    assert!(renewed.android_verified);
    assert_eq!(renewed.key_id, client.key_id);
    assert_eq!(renewed.daily_request_limit, 5);
    assert_eq!(
        store.quota_snapshot(&renewed).unwrap().remaining_requests,
        4
    );
    assert!(store.authenticate(token).is_err());
}

fn enroll_device(
    store: &RelayStore,
    label: &str,
    daily_request_limit: u32,
    private_key_byte: u8,
) -> IssuedKey {
    let private_key = [private_key_byte; 32];
    let signing_key = SigningKey::from_slice(&private_key).expect("signing key");
    let encoded_point = signing_key.verifying_key().to_sec1_point(false);
    let device_pubkey = hex::encode(&encoded_point.as_bytes()[1..]);
    store
        .allow_device(label, &device_pubkey, daily_request_limit)
        .expect("allow device");
    let challenge = store
        .create_enrollment_challenge(&device_pubkey)
        .expect("create challenge");
    let digest = Sha256::digest(challenge.challenge.as_bytes());
    let signature: Signature = signing_key.sign_prehash(&digest).expect("sign challenge");
    assert!(crate::device_proof::verify_enrollment_signature(
        &device_pubkey,
        &challenge.challenge,
        &hex::encode(signature.to_bytes()),
    ));
    store
        .complete_enrollment(&challenge.challenge_id, &device_pubkey, false)
        .expect("complete enrollment")
}

#[test]
fn issued_key_authenticates_without_exposing_secret_in_key_list() {
    let directory = tempdir().expect("temp directory");
    let store = RelayStore::open(&directory.path().join("relay.db"), TEST_PEPPER).expect("store");
    let issued = enroll_device(&store, "device-a", 100, 1);
    let authenticated = store.authenticate(&issued.token).expect("authenticate");
    assert_eq!(authenticated.key_id, issued.key_id);
    assert_eq!(authenticated.label, "device-a");
    assert_eq!(authenticated.device_pubkey, issued.device_pubkey);
    assert!(authenticated.require_inference_scope().is_ok());

    let serialized = serde_json::to_string(&store.list_keys().expect("list keys")).expect("json");
    assert!(!serialized.contains(&issued.token));
    assert!(!serialized.contains(issued.token.rsplit('_').next().expect("secret")));
}

#[test]
fn revoked_key_is_rejected() {
    let directory = tempdir().expect("temp directory");
    let store = RelayStore::open(&directory.path().join("relay.db"), TEST_PEPPER).expect("store");
    let issued = enroll_device(&store, "device-b", 100, 2);
    assert!(store
        .revoke_device(issued.device_pubkey.as_deref().expect("device public key"))
        .expect("revoke"));
    assert!(matches!(
        store.authenticate(&issued.token),
        Err(StoreError::KeyDisabled)
    ));
}

#[test]
fn daily_request_limit_is_atomic_and_persistent() {
    let directory = tempdir().expect("temp directory");
    let path = directory.path().join("relay.db");
    let store = RelayStore::open(&path, TEST_PEPPER).expect("store");
    let issued = enroll_device(&store, "device-c", 2, 3);
    let key = store.authenticate(&issued.token).expect("authenticate");
    store
        .reserve_attempt(&key, "request-1", 10, 100, 2)
        .expect("first reservation");
    store
        .settle_attempt("request-1", true, 7)
        .expect("first settlement");
    store
        .reserve_attempt(&key, "request-2", 10, 100, 2)
        .expect("second reservation");
    assert!(matches!(
        store.reserve_attempt(&key, "request-3", 10, 100, 2),
        Err(StoreError::DailyRequestLimit)
    ));
    drop(store);

    let reopened = RelayStore::open_and_recover(&path, TEST_PEPPER).expect("reopen store");
    let key = reopened
        .authenticate(&issued.token)
        .expect("authenticate again");
    let snapshot = reopened.quota_snapshot(&key).expect("quota snapshot");
    assert_eq!(snapshot.request_count, 2);
    assert_eq!(snapshot.remaining_requests, 0);
    assert_eq!(snapshot.total_tokens, 7);
}

#[test]
fn restart_marks_inflight_attempt_failed_without_refunding_request() {
    let directory = tempdir().expect("temp directory");
    let path = directory.path().join("relay.db");
    let store = RelayStore::open(&path, TEST_PEPPER).expect("store");
    let issued = enroll_device(&store, "device-restart", 3, 4);
    let key = store.authenticate(&issued.token).expect("authenticate");
    store
        .reserve_attempt(&key, "interrupted-request", 50, 1_000, 1)
        .expect("reserve attempt");
    drop(store);

    let administrative_store = RelayStore::open(&path, TEST_PEPPER).expect("admin store");
    let administrative_key = administrative_store
        .authenticate(&issued.token)
        .expect("admin authenticate");
    assert_eq!(
        administrative_store
            .quota_snapshot(&administrative_key)
            .expect("admin quota snapshot")
            .failed_requests,
        0,
        "an administrative database open must not settle live attempts"
    );
    drop(administrative_store);

    let reopened = RelayStore::open_and_recover(&path, TEST_PEPPER).expect("reopen store");
    let key = reopened
        .authenticate(&issued.token)
        .expect("authenticate again");
    let snapshot = reopened.quota_snapshot(&key).expect("quota snapshot");
    assert_eq!(snapshot.request_count, 1);
    assert_eq!(snapshot.failed_requests, 1);
    assert_eq!(snapshot.remaining_requests, 2);
    reopened
        .reserve_attempt(&key, "request-after-restart", 1_000, 1_000, 1)
        .expect("released token reservation");
}

#[test]
fn per_key_inflight_limit_is_atomic() {
    let directory = tempdir().expect("temp directory");
    let store = RelayStore::open(&directory.path().join("relay.db"), TEST_PEPPER).expect("store");
    let issued = enroll_device(&store, "device-inflight", 3, 5);
    let key = store.authenticate(&issued.token).expect("authenticate");
    store
        .reserve_attempt(&key, "request-active", 10, 100, 1)
        .expect("first reservation");
    assert!(matches!(
        store.reserve_attempt(&key, "request-blocked", 10, 100, 1),
        Err(StoreError::KeyInflightLimit)
    ));
    store
        .settle_attempt("request-active", true, 7)
        .expect("settle active request");
    store
        .reserve_attempt(&key, "request-after-settle", 10, 100, 1)
        .expect("reservation after settlement");
}

#[test]
fn cancelled_request_guard_releases_the_persistent_inflight_slot() {
    let directory = tempdir().expect("temp directory");
    let store =
        Arc::new(RelayStore::open(&directory.path().join("relay.db"), TEST_PEPPER).expect("store"));
    let issued = enroll_device(&store, "device-cancelled", 3, 7);
    let key = store.authenticate(&issued.token).expect("authenticate");
    store
        .reserve_attempt(&key, "request-cancelled", 10, 100, 1)
        .expect("reserve cancelled attempt");

    drop(AttemptSettlement::new(
        Arc::clone(&store),
        "request-cancelled".to_owned(),
    ));

    let snapshot = store.quota_snapshot(&key).expect("quota snapshot");
    assert_eq!(snapshot.request_count, 1);
    assert_eq!(snapshot.successful_requests, 0);
    assert_eq!(snapshot.failed_requests, 1);
    store
        .reserve_attempt(&key, "request-after-cancel", 10, 100, 1)
        .expect("released inflight slot after cancellation");
}

#[test]
fn admin_key_is_isolated_from_client_usage() {
    let directory = tempdir().expect("temp directory");
    let store = RelayStore::open(&directory.path().join("relay.db"), TEST_PEPPER).expect("store");
    let client = enroll_device(&store, "device-client", 100, 6);
    let admin = store
        .issue_admin_key("website-admin")
        .expect("issue admin key");
    let admin_key = store
        .authenticate(&admin.token)
        .expect("authenticate admin");

    assert!(admin_key.require_scope("usage.admin.read").is_ok());
    assert!(admin_key.require_scope("usage.admin.write").is_ok());
    assert!(matches!(
        admin_key.require_scope("chat.completions"),
        Err(StoreError::ScopeDenied)
    ));
    assert_eq!(store.active_key_count().expect("active client count"), 1);

    let page = store
        .admin_usage_page(Utc::now().date_naive(), 1, 50, "all")
        .expect("admin usage page");
    assert_eq!(page.schema_version, 1);
    assert_eq!(page.total, 1);
    assert_eq!(page.devices.len(), 1);
    assert_eq!(page.devices[0].key_id, client.key_id);
    assert_eq!(page.devices[0].device_pubkey, client.device_pubkey.unwrap());
    assert_ne!(page.devices[0].key_id, admin.key_id);
}

#[test]
fn admin_allowlist_includes_devices_before_and_after_enrollment() {
    let directory = tempdir().expect("temp directory");
    let store = RelayStore::open(&directory.path().join("relay.db"), TEST_PEPPER).expect("store");
    let pending_pubkey = "ab".repeat(64);
    store
        .allow_device("device-pending", &pending_pubkey, 250)
        .expect("allow pending device");
    let active = enroll_device(&store, "device-active", 100, 13);

    let page = store
        .admin_allowlist_page(1, 50, "enabled")
        .expect("admin allowlist page");
    assert_eq!(page.schema_version, 1);
    assert_eq!(page.total, 2);
    assert_eq!(page.enrolled_total, 1);
    assert_eq!(page.devices.len(), 2);

    let pending = page
        .devices
        .iter()
        .find(|device| device.device_pubkey == pending_pubkey)
        .expect("pending device");
    assert_eq!(pending.enrollment_status, "not_enrolled");
    assert!(pending.key_id.is_none());
    assert_eq!(pending.daily_request_limit, 250);

    let enrolled = page
        .devices
        .iter()
        .find(|device| Some(device.device_pubkey.as_str()) == active.device_pubkey.as_deref())
        .expect("enrolled device");
    assert_eq!(enrolled.enrollment_status, "active");
    assert_eq!(enrolled.key_id.as_deref(), Some(active.key_id.as_str()));
    assert!(enrolled.key_created_at_epoch.is_some());
}

#[test]
fn admin_usage_and_daily_limit_update_are_consistent() {
    let directory = tempdir().expect("temp directory");
    let store = RelayStore::open(&directory.path().join("relay.db"), TEST_PEPPER).expect("store");
    let client = enroll_device(&store, "device-usage", 3, 7);
    let other = enroll_device(&store, "device-other", 5, 8);
    let admin = store
        .issue_admin_key("website-admin")
        .expect("issue admin key");
    let key = store
        .authenticate(&client.token)
        .expect("authenticate client");

    store
        .reserve_attempt(&key, "request-success", 10, 100, 1)
        .expect("reserve successful request");
    store
        .settle_attempt("request-success", true, 17)
        .expect("settle successful request");
    store
        .reserve_attempt(&key, "request-failed", 10, 100, 1)
        .expect("reserve failed request");
    store
        .settle_attempt("request-failed", false, 0)
        .expect("settle failed request");

    let first_page = store
        .admin_usage_page(Utc::now().date_naive(), 1, 1, "enabled")
        .expect("first usage page");
    assert_eq!(first_page.total, 2);
    assert_eq!(first_page.total_pages, 2);
    let usage = &first_page.devices[0];
    assert_eq!(usage.key_id, client.key_id);
    assert_eq!(usage.device_pubkey, client.device_pubkey.clone().unwrap());
    assert_eq!(usage.request_count, 2);
    assert_eq!(usage.successful_requests, 1);
    assert_eq!(usage.failed_requests, 1);
    assert_eq!(usage.total_tokens, 17);
    assert_eq!(usage.remaining_requests, 1);

    let update = store
        .update_daily_request_limit(
            &admin.key_id,
            client.device_pubkey.as_deref().expect("device public key"),
            10,
        )
        .expect("update daily limit")
        .expect("client exists");
    assert_eq!(update.schema_version, 1);
    assert_eq!(update.device_pubkey, client.device_pubkey.clone().unwrap());
    assert_eq!(update.previous_daily_request_limit, 3);
    assert_eq!(update.daily_request_limit, 10);
    let updated_key = store
        .authenticate(&client.token)
        .expect("authenticate updated client");
    assert_eq!(updated_key.daily_request_limit, 10);
    assert_eq!(
        store
            .quota_snapshot(&updated_key)
            .expect("updated quota snapshot")
            .remaining_requests,
        8
    );
    assert!(store
        .update_daily_request_limit(&admin.key_id, &"ab".repeat(64), 10)
        .expect("missing target lookup")
        .is_none());
    assert_ne!(other.key_id, client.key_id);
}

#[test]
fn enrollment_requires_allowlist_and_cannot_be_replayed() {
    let directory = tempdir().expect("temp directory");
    let store = RelayStore::open(&directory.path().join("relay.db"), TEST_PEPPER).expect("store");
    let signing_key = SigningKey::from_slice(&[9_u8; 32]).expect("signing key");
    let encoded_point = signing_key.verifying_key().to_sec1_point(false);
    let device_pubkey = hex::encode(&encoded_point.as_bytes()[1..]);

    assert!(matches!(
        store.create_enrollment_challenge(&device_pubkey),
        Err(StoreError::DeviceNotAllowed)
    ));
    store
        .allow_device("device-replay", &device_pubkey, 100)
        .expect("allow device");
    let challenge = store
        .create_enrollment_challenge(&device_pubkey)
        .expect("create challenge");
    store
        .complete_enrollment(&challenge.challenge_id, &device_pubkey, false)
        .expect("complete enrollment");
    assert!(matches!(
        store.complete_enrollment(&challenge.challenge_id, &device_pubkey, false),
        Err(StoreError::EnrollmentReplay)
    ));
}

#[test]
fn enrollment_rejects_signature_from_another_device() {
    let signing_key = SigningKey::from_slice(&[10_u8; 32]).expect("signing key");
    let other_signing_key = SigningKey::from_slice(&[11_u8; 32]).expect("other signing key");
    let encoded_point = signing_key.verifying_key().to_sec1_point(false);
    let device_pubkey = hex::encode(&encoded_point.as_bytes()[1..]);
    let challenge = "relay-device-enrollment-v1\nchallenge\npubkey\n123";
    let digest = Sha256::digest(challenge.as_bytes());
    let signature: Signature = other_signing_key
        .sign_prehash(&digest)
        .expect("sign challenge");
    assert!(!crate::device_proof::verify_enrollment_signature(
        &device_pubkey,
        challenge,
        &hex::encode(signature.to_bytes()),
    ));
}

#[test]
fn request_preserves_tool_fields_and_replaces_only_model() {
    let request: ChatCompletionRequest = serde_json::from_value(json!({
        "model": "minimax",
        "messages": [{"role": "user", "content": "hello"}],
        "tools": [{"type": "function", "function": {"name": "clock", "parameters": {"type": "object"}}}],
        "tool_choice": "auto",
        "parallel_tool_calls": true,
        "stream": false
    }))
    .expect("request");
    let config = test_config();
    request.validate(&config).expect("valid request");
    let body = request.to_upstream_body(&config.provider);
    assert_eq!(body["model"], "MiniMax-M3");
    assert_eq!(body["tools"][0]["function"]["name"], "clock");
    assert_eq!(body["parallel_tool_calls"], true);
}

#[test]
fn request_rejects_caller_controlled_upstream_fields() {
    let request: ChatCompletionRequest = serde_json::from_value(json!({
        "model": "minimax",
        "messages": [{"role": "user", "content": "hello"}],
        "base_url": "https://attacker.invalid/v1"
    }))
    .expect("request");
    assert!(request.validate(&test_config()).is_err());
}

#[test]
fn sse_rewriter_masks_upstream_model_and_preserves_usage() {
    let (line, tokens) = rewrite_sse_line(
        b"data: {\"model\":\"MiniMax-M3\",\"usage\":{\"total_tokens\":9}}\n".to_vec(),
        "minimax",
    );
    let text = String::from_utf8(line).expect("utf8");
    assert!(text.contains("\"model\":\"minimax\""));
    assert!(!text.contains("MiniMax-M3"));
    assert_eq!(tokens, 9);
}

#[test]
fn upstream_response_size_limit_rejects_overflow_and_oversized_chunks() {
    assert_eq!(
        checked_upstream_response_size(512, 512, 1024).unwrap(),
        1024
    );
    let oversized = checked_upstream_response_size(1024, 1, 1024).unwrap_err();
    assert_eq!(oversized.code, "upstream_response_too_large");
    let overflow = checked_upstream_response_size(usize::MAX, 1, usize::MAX).unwrap_err();
    assert_eq!(overflow.code, "upstream_response_too_large");
}

#[test]
fn deployment_contract_hides_internal_routes_and_hardens_the_service() {
    let nginx = include_str!("../deploy/nginx-llm-relay.conf");
    let security_logging = include_str!("../deploy/nginx-llm-relay-logging.conf");
    for expected in [
        "location = /health",
        "location ^~ /health/",
        "location ^~ /internal/",
        "ssl_protocols TLSv1.2 TLSv1.3",
        "ssl_client_certificate /etc/nginx/certs/cloudflare-origin-pull-ca.pem",
        "ssl_verify_client on",
        "access_log /var/log/nginx/llm-relay-origin-access.log llm_relay_origin",
        "Strict-Transport-Security",
        "proxy_set_header Forwarded \"\"",
        "limit_except GET POST",
        "client_max_body_size 50m",
    ] {
        assert!(
            nginx.contains(expected),
            "missing nginx hardening: {expected}"
        );
    }
    for forbidden in ["listen 80;", "listen 443 ssl;"] {
        assert!(
            !nginx.lines().any(|line| line.trim() == forbidden),
            "IPv4 origin listener must remain absent: {forbidden}"
        );
    }
    for expected in [
        "$request_id",
        "$remote_addr",
        "$realip_remote_addr",
        "$ssl_client_verify",
        "$request_method",
        "$uri",
        "$status",
        "$request_time",
    ] {
        assert!(
            security_logging.contains(expected),
            "missing origin audit field: {expected}"
        );
    }
    for forbidden in [
        "$request_uri",
        "$args",
        "$http_cookie",
        "$http_authorization",
        "$request_body",
    ] {
        assert!(
            !security_logging.contains(forbidden),
            "origin audit log must not include {forbidden}"
        );
    }
    let service = include_str!("../deploy/llm-relay.service");
    for expected in [
        "NoNewPrivileges=true",
        "PrivateMounts=true",
        "ProtectProc=invisible",
        "RestrictNamespaces=true",
        "CapabilityBoundingSet=",
        "LimitCORE=0",
    ] {
        assert!(
            service.contains(expected),
            "missing service hardening: {expected}"
        );
    }
}

#[test]
fn provider_native_endpoint_urls_stay_under_the_configured_base() {
    let provider = ModelProvider {
        alias: "public".to_string(),
        base_url: "https://provider.example/v1".to_string(),
        api_key: "secret".to_string(),
        model: "model".to_string(),
        vendor: "fixture".to_string(),
    };
    assert_eq!(
        provider.endpoint_url("/speech_to_text"),
        "https://provider.example/v1/speech_to_text"
    );
}

fn test_config() -> RelayConfig {
    RelayConfig {
        auto_device_limit: Some(10),
        require_android_proof: false,
        verifier_socket: "/run/android-proof/verify.sock".into(),
        listen_addr: "127.0.0.1:8796".parse().expect("listen address"),
        store: StoreConfig {
            database_path: "unused.db".into(),
            key_pepper: TEST_PEPPER.to_owned(),
        },
        default_model: "minimax".to_owned(),
        provider: ModelProvider {
            alias: "minimax".to_owned(),
            base_url: "https://api.minimaxi.com/v1".to_owned(),
            api_key: "test-upstream-key".to_owned(),
            model: "MiniMax-M3".to_owned(),
            vendor: "minimax".to_owned(),
        },
        upstream_timeout: std::time::Duration::from_secs(30),
        max_request_body_bytes: 1024 * 1024,
        max_upstream_response_bytes: 4 * 1024 * 1024,
        max_messages: 16,
        max_tools: 16,
        max_inflight: 4,
        max_inflight_per_key: 2,
        limits: QuotaLimits {
            requests_per_minute: 20,
            requests_per_day: 100,
            tokens_per_day: 100_000,
            max_tokens_per_request: 4096,
        },
    }
}
