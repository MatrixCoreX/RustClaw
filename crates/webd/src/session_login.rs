use super::*;

pub(super) struct LoginIdentity {
    pub(super) user_key: String,
    pub(super) username: String,
    pub(super) role: String,
}

pub(super) fn issue_login_session(
    state: &AppState,
    headers: &HeaderMap,
    client_ip: IpAddr,
    secure_cookie: bool,
    identity: LoginIdentity,
) -> Response {
    let LoginIdentity {
        user_key,
        username,
        role,
    } = identity;
    let username = username.as_str();
    let previous_session_ids = extract_session_ids(headers, &state.cookie_name);
    let sid = Uuid::new_v4().to_string();
    let session_digest = session_id_digest(&sid);
    let session_handle = Uuid::new_v4().to_string();
    let csrf_token = new_csrf_token();
    let created = now_unix_secs();
    let expires = created + state.session_ttl_secs;
    let nni_navigation_visible = {
        let mut guard = state.sessions.lock().expect("sessions mutex");
        expire_sessions(&mut guard, created);
        let normalized_username = canonical_username(username);
        let nni_navigation_visible = guard
            .values()
            .filter(|entry| canonical_username(&entry.username) == normalized_username)
            .max_by_key(|entry| entry.last_activity_unix)
            .is_some_and(|entry| entry.nni_navigation_visible);

        for entry in guard.values_mut().filter(|entry| {
            canonical_username(&entry.username) == normalized_username
                && session_is_active(entry, created)
        }) {
            end_session(entry, created, "signed_in_elsewhere");
        }
        for previous_session_id in previous_session_ids {
            if let Some(entry) = guard.get_mut(&session_id_digest(&previous_session_id)) {
                end_session(entry, created, "replaced_by_login");
            }
        }
        guard.insert(
            session_digest,
            SessionEntry {
                user_key,
                session_handle,
                username: username.trim().to_string(),
                role,
                client_ip: client_ip.to_string(),
                client_platform: bounded_session_header(
                    headers,
                    &HeaderName::from_static("sec-ch-ua-platform"),
                    MAX_SESSION_PLATFORM_BYTES,
                ),
                user_agent: bounded_session_header(
                    headers,
                    &header::USER_AGENT,
                    MAX_SESSION_USER_AGENT_BYTES,
                ),
                created_unix: created,
                last_activity_unix: created,
                expires_unix: expires,
                csrf_token: csrf_token.clone(),
                ended_unix: None,
                end_reason: None,
                nni_navigation_visible,
            },
        );
        persist_session_snapshot(state, &guard);
        nni_navigation_visible
    };
    let cookie = session_cookie_value(
        &session_cookie_name(&state.cookie_name, secure_cookie),
        &sid,
        state.session_ttl_secs,
        secure_cookie,
    );
    let mut res = Json(json!({
        "ok": true,
        "data": {
            "logged_in": true,
            "csrf_token": csrf_token,
            "nni_navigation_visible": nni_navigation_visible,
        }
    }))
    .into_response();
    if let Ok(v) = HeaderValue::from_str(&cookie) {
        res.headers_mut().insert(header::SET_COOKIE, v);
    }
    with_no_store(res)
}

pub(super) fn login_client_ip(
    headers: &HeaderMap,
    client_addr: SocketAddr,
    trust_forwarded_from_loopback: bool,
) -> IpAddr {
    if !trust_forwarded_from_loopback || !client_addr.ip().is_loopback() {
        return client_addr.ip();
    }
    headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.rsplit(',').next())
        .map(str::trim)
        .and_then(|value| value.parse::<IpAddr>().ok())
        .unwrap_or_else(|| client_addr.ip())
}

fn prune_login_attempts(attempts: &mut HashMap<LoginAttemptKey, LoginAttemptEntry>, now: u64) {
    attempts.retain(|_, entry| {
        entry.locked_until_unix > now
            || now.saturating_sub(entry.last_failure_unix) <= LOGIN_ATTEMPT_RETENTION_SECS
    });
}

pub(super) fn login_retry_after(state: &AppState, key: &LoginAttemptKey, now: u64) -> Option<u64> {
    let mut attempts = state.login_attempts.lock().expect("login attempts mutex");
    prune_login_attempts(&mut attempts, now);
    let entry = attempts.get(key)?;
    if entry.locked_until_unix > now {
        return Some(entry.locked_until_unix - now);
    }
    if entry.locked_until_unix != 0 {
        attempts.remove(key);
    }
    None
}

pub(super) fn record_login_failure(
    state: &AppState,
    key: LoginAttemptKey,
    now: u64,
) -> Option<u64> {
    let mut attempts = state.login_attempts.lock().expect("login attempts mutex");
    prune_login_attempts(&mut attempts, now);
    if attempts.len() >= MAX_LOGIN_ATTEMPT_KEYS && !attempts.contains_key(&key) {
        if let Some(oldest_key) = attempts
            .iter()
            .filter(|(_, entry)| entry.locked_until_unix <= now)
            .min_by_key(|(_, entry)| entry.last_failure_unix)
            .map(|(key, _)| key.clone())
        {
            attempts.remove(&oldest_key);
        } else {
            return Some(state.login_lockout_secs);
        }
    }
    let entry = attempts.entry(key).or_insert(LoginAttemptEntry {
        consecutive_failures: 0,
        locked_until_unix: 0,
        last_failure_unix: now,
    });
    entry.last_failure_unix = now;
    entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
    if entry.consecutive_failures < state.login_failure_limit {
        return None;
    }
    entry.locked_until_unix = now.saturating_add(state.login_lockout_secs);
    Some(state.login_lockout_secs)
}

pub(super) fn clear_login_failures(state: &AppState, key: &LoginAttemptKey) {
    state
        .login_attempts
        .lock()
        .expect("login attempts mutex")
        .remove(key);
}

pub(super) fn login_locked_response(retry_after: u64, origin: Option<&HeaderValue>) -> Response {
    let mut response = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(json!({
            "ok": false,
            "error": "login_temporarily_locked",
            "error_code": "login_temporarily_locked",
            "data": { "retry_after_seconds": retry_after }
        })),
    )
        .into_response();
    if let Ok(value) = HeaderValue::from_str(&retry_after.to_string()) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    with_cors(response, origin)
}
