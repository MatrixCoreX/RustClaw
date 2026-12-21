use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use claw_core::channel_provider_error::ChannelProviderFailureClass;
use serde_json::json;
use serde_json::Value;
use tokio::net::TcpListener;

use super::{
    decode_ilink_provider_failure, is_explicit_unaccepted_sendmessage, post_ilink_json, IlinkAuth,
};

#[derive(Default)]
struct RetryServerState {
    calls: AtomicUsize,
    bodies: Mutex<Vec<Value>>,
}

async fn transient_sendmessage(
    State(state): State<Arc<RetryServerState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    state.bodies.lock().expect("body lock").push(body);
    let call = state.calls.fetch_add(1, Ordering::SeqCst);
    if call == 0 {
        Json(json!({"ret": -2}))
    } else {
        Json(json!({"ret": 0}))
    }
}

#[test]
fn http_200_session_timeout_is_a_typed_authentication_failure() {
    let error = decode_ilink_provider_failure(
        "sendmessage",
        &json!({"ret": -14, "errmsg": "must not escape"}),
    )
    .expect("provider failure");

    assert_eq!(
        error.failure_class,
        ChannelProviderFailureClass::Authentication
    );
    assert_eq!(error.provider_error_code.as_deref(), Some("-14"));
    assert!(!error.to_string().contains("must not escape"));
}

#[test]
fn zero_or_absent_provider_codes_are_success() {
    for value in [json!({}), json!({"ret": 0}), json!({"errcode": 0})] {
        assert!(decode_ilink_provider_failure("sendmessage", &value).is_none());
    }
}

#[test]
fn only_explicit_unaccepted_sendmessage_is_locally_retryable() {
    let rejected = decode_ilink_provider_failure("sendmessage", &json!({"ret": -2}))
        .expect("provider rejection")
        .to_string();
    let expired = decode_ilink_provider_failure("sendmessage", &json!({"ret": -14}))
        .expect("session failure")
        .to_string();
    let other_operation = decode_ilink_provider_failure("getconfig", &json!({"ret": -2}))
        .expect("provider rejection")
        .to_string();

    assert!(is_explicit_unaccepted_sendmessage(&rejected));
    assert!(!is_explicit_unaccepted_sendmessage(&expired));
    assert!(!is_explicit_unaccepted_sendmessage(&other_operation));
}

#[tokio::test]
async fn explicit_unaccepted_sendmessage_retries_the_same_part() {
    let state = Arc::new(RetryServerState::default());
    let app = Router::new()
        .route("/ilink/bot/sendmessage", post(transient_sendmessage))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test server");
    let address = listener.local_addr().expect("test server address");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve test API");
    });
    let body = json!({
        "msg": {
            "client_id": "stable-part-id",
            "context_token": "context",
            "item_list": [{"type": 1, "text_item": {"text": "result"}}]
        }
    });

    let result = post_ilink_json(
        &reqwest::Client::new(),
        &format!("http://{address}"),
        "bot-token",
        IlinkAuth {
            sk_route_tag: "",
            wechat_uin_base64: "",
        },
        "ilink/bot/sendmessage",
        &body,
        5_000,
    )
    .await;

    assert_eq!(result.expect("retry succeeds"), json!({"ret": 0}));
    assert_eq!(state.calls.load(Ordering::SeqCst), 2);
    let bodies = state.bodies.lock().expect("body lock");
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0]["msg"]["client_id"], "stable-part-id");
    assert_eq!(bodies[1]["msg"]["client_id"], "stable-part-id");
}

#[test]
fn send_rejection_is_terminal_after_the_local_retry_budget() {
    let err = decode_ilink_provider_failure("sendmessage", &json!({"errcode":-2})).unwrap();
    assert_eq!(err.failure_class, ChannelProviderFailureClass::NotAccepted);
    assert!(!err.failure_class.retryable());
    assert_eq!(
        err.failure_class.error_code(),
        "channel.provider.not_accepted"
    );
    assert_eq!(
        decode_ilink_provider_failure("getconfig", &json!({"ret":-2}))
            .unwrap()
            .failure_class,
        ChannelProviderFailureClass::Unknown
    );
    assert_eq!(
        decode_ilink_provider_failure("sendmessage", &json!({"ret":-99}))
            .unwrap()
            .failure_class,
        ChannelProviderFailureClass::Unknown
    );
}

#[tokio::test]
async fn persistent_send_rejection_stops_after_three_identical_requests() {
    let state = Arc::new(RetryServerState::default());
    let app = Router::new()
        .route(
            "/sendmessage",
            post(
                |State(s): State<Arc<RetryServerState>>, Json(body): Json<Value>| async move {
                    s.bodies.lock().unwrap().push(body);
                    Json(json!({"errcode":-2}))
                },
            ),
        )
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let body = json!({"msg":{"client_id":"same-part"}});
    let err = post_ilink_json(
        &reqwest::Client::new(),
        &format!("http://{addr}"),
        "test",
        IlinkAuth {
            sk_route_tag: "",
            wechat_uin_base64: "",
        },
        "sendmessage",
        &body,
        5000,
    )
    .await
    .unwrap_err();
    handle.abort();
    assert!(is_explicit_unaccepted_sendmessage(&err));
    assert_eq!(*state.bodies.lock().unwrap(), vec![body; 3]);
}

#[test]
fn send_status_preserves_explicit_codes_and_rejects_ambiguous_receipts() {
    for value in [json!({"ret":"0"}), json!({"errcode":"0","ret":0})] {
        assert!(decode_ilink_provider_failure("sendmessage", &value).is_none());
    }
    for value in [json!({"ret":"-2"}), json!({"errcode":"-2","ret":0})] {
        let err = decode_ilink_provider_failure("sendmessage", &value).unwrap();
        assert!(is_explicit_unaccepted_sendmessage(&err.to_string()));
    }
    for value in [
        Value::Null,
        json!([]),
        json!({"errcode": null}),
        json!({"ret":"unknown"}),
        json!({"ret":-2,"errcode":-14}),
        json!({"ret":"not-a-status","errcode":-2}),
    ] {
        let err = decode_ilink_provider_failure("sendmessage", &value).unwrap();
        assert_eq!(
            err.failure_class,
            ChannelProviderFailureClass::InvalidResponse
        );
        assert!(!is_explicit_unaccepted_sendmessage(&err.to_string()));
    }
}

#[tokio::test]
async fn uncertain_receipt_after_rejection_stops_retries_immediately() {
    let state = Arc::new(RetryServerState::default());
    let app = Router::new()
        .route(
            "/sendmessage",
            post(|State(s): State<Arc<RetryServerState>>| async move {
                let count = s.calls.fetch_add(1, Ordering::SeqCst);
                if count == 0 {
                    Json(json!({"ret":"-2"}))
                } else {
                    Json(json!({"ret":null}))
                }
            }),
        )
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let error = post_ilink_json(
        &reqwest::Client::new(),
        &format!("http://{addr}"),
        "test",
        IlinkAuth {
            sk_route_tag: "",
            wechat_uin_base64: "",
        },
        "sendmessage",
        &json!({"msg":{"client_id":"same-part"}}),
        5000,
    )
    .await
    .unwrap_err();
    handle.abort();
    assert!(!is_explicit_unaccepted_sendmessage(&error));
    assert_eq!(state.calls.load(Ordering::SeqCst), 2);
}
