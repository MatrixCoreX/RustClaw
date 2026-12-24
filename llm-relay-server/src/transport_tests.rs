use super::{outbound_client, request_token, HeaderMap};
use axum::{response::Redirect, routing::get, Router};

#[test]
fn require_a_single_relay_credential() {
    for (header, value) in [("authorization", "Bearer abc"), ("x-relay-key", "abc")] {
        let mut h = HeaderMap::new();
        h.append(header, value.parse().unwrap());
        assert_eq!(request_token(&h).as_deref(), Some("abc"));
        h.append(header, value.parse().unwrap());
        assert!(request_token(&h).is_none());
        h.insert(header, "Bearer abc, def".parse().unwrap());
        assert!(request_token(&h).is_none());
    }
    let mut h = HeaderMap::new();
    h.append("authorization", "Bearer abc".parse().unwrap());
    h.append("x-relay-key", "abc".parse().unwrap());
    assert!(request_token(&h).is_none());
}

#[tokio::test]
async fn credentialed_requests_do_not_follow_upstream_redirects() {
    let server = Router::new()
        .route("/", get(|| async { Redirect::temporary("/second") }))
        .route("/second", get(|| async { "unexpected" }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
    let response = outbound_client(std::time::Duration::from_secs(3))
        .unwrap()
        .get(format!("http://{address}/"))
        .bearer_auth("fixture")
        .send()
        .await
        .unwrap();
    task.abort();
    assert_eq!(response.status().as_u16(), 307);
}
