use super::*;

fn login() -> FeishuLogin {
    FeishuLogin::new(
        "cli_fixture".to_owned(),
        "fixture_secret".to_owned(),
        "tenant_a".to_owned(),
        "https://workspace.example/console",
    )
    .expect("safe HTTPS fixture")
}

#[test]
fn oauth_state_is_browser_bound_single_use_and_expires() {
    let login = login();
    let task_id = Uuid::new_v4();
    let (state, redirect) = login.begin(100, Some(task_id)).unwrap();
    let stolen_cookie = state_token();
    assert!(login.consume(105, &state, &stolen_cookie).is_none());
    let pending = login.consume(105, &state, &state).unwrap();
    assert_eq!(pending.task_id, Some(task_id));
    assert!(login.consume(106, &state, &state).is_none());
    let params = redirect.query_pairs().collect::<HashMap<_, _>>();
    assert_eq!(params["state"], state);
    assert_eq!(params["target_tenant"], "tenant_a");
    assert_eq!(params["code_challenge_method"], "S256");
    assert_eq!(
        params["code_challenge"],
        URL_SAFE_NO_PAD.encode(Sha256::digest(pending.verifier.as_bytes()))
    );
    assert!(!redirect.as_str().contains("fixture_secret"));
    let (state, _) = login.begin(110, None).unwrap();
    assert!(login.consume(110 + TTL, &state, &state).is_none());
}

#[test]
fn oauth_requires_an_exact_tenant_and_does_not_put_tokens_in_the_console_url() {
    let login = login();
    let mut response =
        json!({"code":0,"data":{"open_id":"ou_fixture","tenant_key":"tenant_wrong"}});
    assert!(login.validate_provider_identity(&response).is_err());
    response["data"]["tenant_key"] = json!("tenant_a");
    assert_eq!(
        login.validate_provider_identity(&response),
        Ok("ou_fixture".into())
    );
    for invalid in [
        "http://workspace.example/console",
        "https://user:pass@workspace.example",
        "https://workspace.example/?token=abc",
    ] {
        assert!(checked_console(invalid).is_none());
    }
    let url = login.console_destination(Some(Uuid::nil()));
    assert_eq!(url.as_str(), "https://workspace.example/console?signin=feishu&page=tasks&task=00000000-0000-0000-0000-000000000000");
}

#[test]
fn oauth_state_cookie_is_confined_to_https_and_browser_only() {
    let state = state_token();
    let cookie = state_cookie_value(&state, TTL);
    let raw = cookie.to_str().unwrap();
    assert!(raw.starts_with("__Host-"));
    assert!(raw.contains("Path=/; HttpOnly; Secure; SameSite=Lax"));
    let mut headers = HeaderMap::new();
    headers.insert(
        header::COOKIE,
        HeaderValue::from_str(&format!("other=value; {STATE_COOKIE}={state}")).unwrap(),
    );
    assert_eq!(read_state_cookie(&headers), Some(state.as_str()));
}
