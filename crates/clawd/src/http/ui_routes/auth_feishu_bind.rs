async fn get_auth_keys(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> (StatusCode, Json<ApiResponse<Value>>) {
    let identity = match require_ui_identity(&state, &headers) {
        Ok(identity) => identity,
        Err(resp) => return resp,
    };
    match list_auth_keys(&state) {
        Ok(rows) => {
            let list: Vec<Value> = rows
                .into_iter()
                .filter(|row| {
                    identity.role.eq_ignore_ascii_case("admin") || row.user_key == identity.user_key
                })
                .map(|row| {
                    json!({
                        "key_id": row.key_id,
                        "user_key_masked": row.user_key_masked,
                        "role": row.role,
                        "enabled": row.enabled != 0,
                        "created_at": row.created_at,
                        "last_used_at": row.last_used_at,
                        "webd_username": row.webd_username,
                        "current_key": row.user_key == identity.user_key,
                    })
                })
                .collect();
            (
                StatusCode::OK,
                Json(ApiResponse {
                    ok: true,
                    data: Some(json!({ "keys": list })),
                    error: None,
                }),
            )
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: Some(format!("list auth keys failed: {err}")),
            }),
        ),
    }
}

async fn get_auth_key_full_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(key_id): AxumPath<i64>,
) -> (StatusCode, Json<ApiResponse<Value>>) {
    let identity = match require_ui_identity(&state, &headers) {
        Ok(identity) => identity,
        Err(resp) => return resp,
    };
    if !identity.role.eq_ignore_ascii_case("admin") {
        return (
            StatusCode::FORBIDDEN,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: Some("only admin can reveal auth keys".to_string()),
            }),
        );
    }

    match get_auth_key_value_by_id(&state, key_id) {
        Ok(Some(user_key)) => (
            StatusCode::OK,
            Json(ApiResponse {
                ok: true,
                data: Some(json!({ "user_key": user_key })),
                error: None,
            }),
        ),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: Some("auth key not found".to_string()),
            }),
        ),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: Some(format!("get auth key failed: {err}")),
            }),
        ),
    }
}

fn clamp_channel_bind_ttl_seconds(raw: Option<u64>) -> u64 {
    raw.unwrap_or(FEISHU_BIND_SESSION_DEFAULT_TTL_SECONDS)
        .clamp(
            FEISHU_BIND_SESSION_MIN_TTL_SECONDS,
            FEISHU_BIND_SESSION_MAX_TTL_SECONDS,
        )
}

#[derive(Debug, Deserialize, Default)]
struct OfficialRegistrationInitResponse {
    #[serde(default)]
    supported_auth_methods: Vec<String>,
}

#[derive(Debug, Deserialize, Default)]
struct OfficialRegistrationBeginResponse {
    #[serde(default)]
    device_code: String,
    #[serde(default)]
    verification_uri_complete: String,
    #[serde(default)]
    interval: Option<u64>,
    #[serde(default)]
    expire_in: Option<u64>,
}

struct OfficialRegistrationBegin {
    device_code: String,
    verification_uri_complete: String,
    poll_interval_seconds: i64,
    expire_in: Option<u64>,
}

#[derive(Debug, Deserialize, Default)]
struct OfficialRegistrationUserInfo {
    #[serde(default)]
    open_id: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct OfficialRegistrationPollResponse {
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default)]
    client_secret: Option<String>,
    #[serde(default)]
    user_info: Option<OfficialRegistrationUserInfo>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AgentAppChannel {
    Feishu,
    Lark,
}

impl AgentAppChannel {
    fn channel(self) -> &'static str {
        match self {
            Self::Feishu => "feishu",
            Self::Lark => "lark",
        }
    }

    fn service(self) -> &'static str {
        match self {
            Self::Feishu => "feishud",
            Self::Lark => "larkd",
        }
    }

    fn accounts_env(self) -> &'static str {
        match self {
            Self::Feishu => "FEISHU_ACCOUNTS_BASE_URL",
            Self::Lark => "LARK_ACCOUNTS_BASE_URL",
        }
    }

    fn default_accounts_base_url(self) -> &'static str {
        match self {
            Self::Feishu => FEISHU_OFFICIAL_ACCOUNTS_BASE_URL,
            Self::Lark => LARK_OFFICIAL_ACCOUNTS_BASE_URL,
        }
    }

    fn app_link_base_url(self) -> &'static str {
        match self {
            Self::Feishu => "https://applink.feishu.cn",
            Self::Lark => "https://applink.larksuite.com",
        }
    }
}

fn official_accounts_base_url(platform: AgentAppChannel) -> String {
    claw_core::product_identity::env_string(platform.accounts_env())
        .ok()
        .map(|value| value.trim().trim_end_matches('/').to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| platform.default_accounts_base_url().to_string())
}

async fn begin_official_registration(
    state: &AppState,
    platform: AgentAppChannel,
) -> anyhow::Result<OfficialRegistrationBegin> {
    let init = call_official_registration::<OfficialRegistrationInitResponse>(
        state, platform, &[("action", "init")],
    ).await?;
    if !init
        .supported_auth_methods
        .iter()
        .any(|method| method == "client_secret")
    {
        return Err(ChannelRegistrationTransportError::ResponseInvalid.into());
    }
    let begin = call_official_registration::<OfficialRegistrationBeginResponse>(
        state,
        platform,
        &[
            ("action", "begin"),
            ("archetype", "PersonalAgent"),
            ("auth_method", "client_secret"),
            ("request_user_info", "open_id"),
        ],
    )
    .await?;
    if begin.device_code.trim().is_empty() || begin.verification_uri_complete.trim().is_empty() {
        return Err(ChannelRegistrationTransportError::ResponseInvalid.into());
    }
    let poll_interval_seconds = i64::try_from(begin.interval.unwrap_or(5).max(1))
        .ok()
        .filter(|seconds| {
            *seconds <= crate::repo::channel_registration::MAX_REGISTRATION_POLL_INTERVAL_SECONDS
        })
        .ok_or(ChannelRegistrationTransportError::ResponseInvalid)?;
    Ok(OfficialRegistrationBegin {
        device_code: begin.device_code,
        verification_uri_complete: begin.verification_uri_complete,
        poll_interval_seconds,
        expire_in: begin.expire_in,
    })
}

async fn poll_official_registration(
    state: &AppState,
    platform: AgentAppChannel,
    device_code: &str,
) -> anyhow::Result<OfficialRegistrationPollResponse> {
    call_official_registration::<OfficialRegistrationPollResponse>(
        state,
        platform,
        &[("action", "poll"), ("device_code", device_code)],
    )
    .await
}

fn agent_app_entry_url_for_app_id(platform: AgentAppChannel, app_id: &str) -> Option<String> {
    let trimmed = app_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(format!(
        "{}/client/bot/open?appId={trimmed}",
        platform.app_link_base_url()
    ))
}

fn channel_bind_entry_url(
    state: &AppState,
    platform: AgentAppChannel,
    session: Option<&PendingChannelBindSession>,
) -> Option<String> {
    let configured_app_id = match platform {
        AgentAppChannel::Feishu => load_feishu_config_response(state, None)
            .ok()
            .filter(|config| config.bind_ready)
            .map(|config| config.app_id),
        AgentAppChannel::Lark => load_lark_config_response(state, None)
            .ok()
            .filter(|config| config.bind_ready)
            .map(|config| config.app_id),
    };
    if let Some(app_id) = configured_app_id {
        if let Some(entry_url) = agent_app_entry_url_for_app_id(platform, &app_id) {
            return Some(entry_url);
        }
    }
    session
        .and_then(|session| session.install_verification_url.clone())
        .filter(|url| !url.trim().is_empty())
}

fn channel_bind_session_response(
    state: &AppState,
    platform: AgentAppChannel,
    session: PendingChannelBindSession,
) -> FeishuBindSessionStatusResponse {
    let entry_url = channel_bind_entry_url(state, platform, Some(&session));
    let error_text = channel_bind_session_public_error(&session);
    FeishuBindSessionStatusResponse {
        session_id: session.id,
        channel: session.channel,
        bind_token: session.bind_token,
        status: session.status,
        external_user_id: session.external_user_id,
        external_chat_id: session.external_chat_id,
        error_text,
        created_at: session.created_at,
        updated_at: session.updated_at,
        expires_at: session.expires_at,
        entry_url,
        poll_interval_seconds: session
            .install_poll_interval_seconds
            .and_then(|seconds| u64::try_from(seconds).ok()),
    }
}

fn maybe_expire_channel_bind_session(
    db: &mut rusqlite::Connection,
    session: PendingChannelBindSession,
) -> anyhow::Result<PendingChannelBindSession> {
    if matches!(session.status.as_str(), "pending" | "detected") {
        let expires_at = session.expires_at.parse::<i64>().unwrap_or_default();
        if expires_at > 0 && expires_at <= current_unix_ts() {
            return mark_pending_channel_bind_session_expired(db, session.id);
        }
    }
    Ok(session)
}

fn find_detectable_channel_bind_session(
    db: &rusqlite::Connection,
    platform: AgentAppChannel,
    bind_token: Option<&str>,
) -> anyhow::Result<Option<PendingChannelBindSession>> {
    let Some(bind_token) = bind_token.map(str::trim).filter(|token| !token.is_empty()) else {
        return Ok(None);
    };
    Ok(get_pending_channel_bind_session_by_token(db, bind_token)?
        .filter(|session| session.channel == platform.channel()))
}

async fn start_channel_bind_session(
    state: AppState,
    headers: HeaderMap,
    req: StartFeishuBindSessionRequest,
    platform: AgentAppChannel,
) -> (
    StatusCode,
    Json<ApiResponse<FeishuBindSessionStatusResponse>>,
) {
    let identity = match require_ui_identity(&state, &headers) {
        Ok(identity) => identity,
        Err((status, Json(resp))) => {
            return (
                status,
                Json(ApiResponse {
                    ok: false,
                    data: None,
                    error: resp.error,
                }),
            );
        }
    };
    if !identity.role.eq_ignore_ascii_case("admin") {
        return (
            StatusCode::FORBIDDEN,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: Some(format!(
                    "only admin can start {} binds",
                    platform.channel()
                )),
            }),
        );
    }

    let setup_guard = match lock_channel_configuration(&state, platform).await {
        Ok(guard) => guard,
        Err(error) => return channel_registration_failure_response(&error, "channel_bind_state_unavailable".into()),
    };
    if let Err(error) = require_current_registration_admin(&state, &identity.user_key) {
        return channel_registration_failure_response(&error, "channel_bind_state_unavailable".into());
    }
    let ttl_seconds = clamp_channel_bind_ttl_seconds(req.expires_in_seconds);
    let default_expires_at = current_unix_ts()
        .saturating_add(ttl_seconds as i64)
        .to_string();
    let session = {
        let mut db = match state.core.db.get() {
            Ok(db) => db,
            Err(_) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(ApiResponse {
                        ok: false,
                        data: None,
                        error: Some("db lock poisoned".to_string()),
                    }),
                );
            }
        };
        match create_pending_channel_bind_session(
            &mut db,
            platform.channel(),
            &identity.user_key,
            &default_expires_at,
        ) {
            Ok(session) => session,
            Err(err) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(ApiResponse {
                        ok: false,
                        data: None,
                        error: Some(format!(
                            "create {} bind session failed: {err}",
                            platform.channel()
                        )),
                    }),
                );
            }
        }
    };

    let bind_ready = match platform {
        AgentAppChannel::Feishu => load_feishu_config_response(&state, Some(&identity.user_key))
            .map(|config| config.bind_ready),
        AgentAppChannel::Lark => load_lark_config_response(&state, Some(&identity.user_key))
            .map(|config| config.bind_ready),
    };
    let bind_ready = match bind_ready {
        Ok(bind_ready) => bind_ready,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ApiResponse {
                    ok: false,
                    data: None,
                    error: Some(format!(
                        "read {} config failed: {err}",
                        platform.channel()
                    )),
                }),
            );
        }
    };
    if bind_ready {
        return (
            StatusCode::OK,
            Json(ApiResponse {
                ok: true,
                data: Some(channel_bind_session_response(&state, platform, session)),
                error: None,
            }),
        );
    }

    let prepared = (|| -> anyhow::Result<()> {
        let digest = channel_configuration_fingerprint(&state, platform)?;
        let mut db = state.core.db.get()?;
        crate::repo::channel_registration::prepare_registration(&mut db, &session, &digest)
    })();
    if let Err(error) = prepared {
        return channel_registration_failure_response(&error, "channel_bind_state_unavailable".into());
    }
    drop(setup_guard);
    let begin_result = begin_official_registration(&state, platform).await;
    let _completion_guard = match lock_channel_configuration(&state, platform).await {
        Ok(guard) => guard,
        Err(error) => return channel_registration_failure_response(&error, "channel_bind_state_unavailable".into()),
    };
    let current = match refresh_registration_session(&state, platform, &session) {
        Ok(current) => current,
        Err(err) => {
            return channel_registration_failure_response(
                &err,
                "channel_bind_state_unavailable".to_string(),
            );
        }
    };
    if !matches!(current.status.as_str(), "pending" | "detected")
        || current.install_device_code != session.install_device_code
    {
        return (
            StatusCode::OK,
            Json(ApiResponse {
                ok: true,
                data: Some(channel_bind_session_response(&state, platform, current)),
                error: None,
            }),
        );
    }
    let session = current;
    let prepared = (|| -> anyhow::Result<String> {
        let digest = channel_configuration_fingerprint(&state, platform)?;
        let db = state.core.db.get()?;
        crate::repo::channel_registration::validate_registration_preparation(&db, &session, &digest)?;
        Ok(digest)
    })();
    let config_digest = match prepared {
        Ok(digest) => digest,
        Err(error) => return channel_registration_failure_response(&error, "channel_bind_state_unavailable".into()),
    };
    let begin = match begin_result {
        Ok(begin) => begin,
        Err(err) => {
            let mut db = match state.core.db.get() {
                Ok(db) => db,
                Err(_) => {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(ApiResponse {
                            ok: false,
                            data: None,
                            error: Some("db lock poisoned".to_string()),
                        }),
                    );
                }
            };
            let _ = mark_pending_channel_bind_session_failed(&mut db, session.id, &err.to_string());
            return channel_registration_failure_response(
                &err, "channel_bind_registration_unavailable".into(),
            );
        }
    };
    let begin_expire_seconds = begin.expire_in.unwrap_or(ttl_seconds);
    let host_deadline = match session.expires_at.parse::<i64>() {
        Ok(deadline) if deadline > 0 => deadline,
        _ => return channel_registration_failure_response(
            &ChannelRegistrationTransportError::ResponseInvalid.into(),
            "channel_bind_state_unavailable".into(),
        ),
    };
    let session_expires_at = current_unix_ts()
        .saturating_add(begin_expire_seconds.min(ttl_seconds) as i64)
        .min(host_deadline)
        .to_string();
    let mut db = match state.core.db.get() {
        Ok(db) => db,
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ApiResponse {
                    ok: false,
                    data: None,
                    error: Some("db lock poisoned".to_string()),
                }),
            );
        }
    };
    match crate::repo::channel_registration::attach_registration_install_flow(
        &mut db,
        &session,
        crate::repo::channel_registration::RegistrationInstallFlow {
            device_code: &begin.device_code,
            verification_url: &begin.verification_uri_complete,
            poll_interval_seconds: begin.poll_interval_seconds,
            expires_at: &session_expires_at,
        },
        &config_digest,
    ) {
        Ok(session) => (
            StatusCode::OK,
            Json(ApiResponse {
                ok: true,
                data: Some(channel_bind_session_response(&state, platform, session)),
                error: None,
            }),
        ),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: Some(format!(
                    "persist {} official registration failed: {err}",
                    platform.channel()
                )),
            }),
        ),
    }
}

async fn get_channel_bind_session(
    state: AppState,
    headers: HeaderMap,
    session_id: i64,
    platform: AgentAppChannel,
) -> (
    StatusCode,
    Json<ApiResponse<FeishuBindSessionStatusResponse>>,
) {
    let identity = match require_ui_identity(&state, &headers) {
        Ok(identity) => identity,
        Err((status, Json(resp))) => {
            return (
                status,
                Json(ApiResponse {
                    ok: false,
                    data: None,
                    error: resp.error,
                }),
            );
        }
    };
    if !identity.role.eq_ignore_ascii_case("admin") {
        return (
            StatusCode::FORBIDDEN,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: Some(format!(
                    "only admin can inspect {} binds",
                    platform.channel()
                )),
            }),
        );
    }

    let session = {
        let mut db = match state.core.db.get() {
            Ok(db) => db,
            Err(_) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(ApiResponse {
                        ok: false,
                        data: None,
                        error: Some("db lock poisoned".to_string()),
                    }),
                );
            }
        };
        match get_pending_channel_bind_session_by_id(&db, session_id) {
            Ok(Some(session)) => {
                if session.user_key != identity.user_key || session.channel != platform.channel() {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(ApiResponse {
                            ok: false,
                            data: None,
                            error: Some(format!(
                                "{} bind session not found",
                                platform.channel()
                            )),
                        }),
                    );
                }
                match maybe_expire_channel_bind_session(&mut db, session) {
                    Ok(session) => session,
                    Err(err) => {
                        return (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(ApiResponse {
                                ok: false,
                                data: None,
                                error: Some(format!(
                                    "refresh {} bind session failed: {err}",
                                    platform.channel()
                                )),
                            }),
                        );
                    }
                }
            }
            Ok(None) => {
                return (
                    StatusCode::NOT_FOUND,
                    Json(ApiResponse {
                        ok: false,
                        data: None,
                        error: Some(format!(
                            "{} bind session not found",
                            platform.channel()
                        )),
                    }),
                );
            }
            Err(err) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(ApiResponse {
                        ok: false,
                        data: None,
                        error: Some(format!(
                            "get {} bind session failed: {err}",
                            platform.channel()
                        )),
                    }),
                );
            }
        }
    };

    match maybe_complete_official_scan(&state, platform, session).await {
        Ok(session) => (
            StatusCode::OK,
            Json(ApiResponse {
                ok: true,
                data: Some(channel_bind_session_response(&state, platform, session)),
                error: None,
            }),
        ),
        Err(err) => channel_registration_failure_response(
            &err,
            format!("refresh {} bind session failed: {err}", platform.channel()),
        ),
    }
}

async fn detect_channel_bind_session(
    state: AppState,
    req: DetectFeishuBindSessionRequest,
    platform: AgentAppChannel,
) -> (
    StatusCode,
    Json<ApiResponse<DetectFeishuBindSessionResponse>>,
) {
    let external_user_id = req.external_user_id.trim();
    let external_chat_id = req.external_chat_id.trim();
    let bind_token = req
        .bind_token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty());
    if external_user_id.is_empty() || external_chat_id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: Some("external_user_id and external_chat_id are required".to_string()),
            }),
        );
    }
    if bind_token.is_none() {
        return (
            StatusCode::OK,
            Json(ApiResponse {
                ok: true,
                data: Some(DetectFeishuBindSessionResponse {
                    matched: false,
                    session: None,
                    identity: None,
                    pending_resume: None,
                }),
                error: None,
            }),
        );
    }

    let mut db = match state.core.db.get() {
        Ok(db) => db,
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ApiResponse {
                    ok: false,
                    data: None,
                    error: Some("db lock poisoned".to_string()),
                }),
            );
        }
    };
    let Some(session) = (match find_detectable_channel_bind_session(&db, platform, bind_token) {
        Ok(session) => session,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ApiResponse {
                    ok: false,
                    data: None,
                    error: Some(format!(
                        "load {} bind session failed: {err}",
                        platform.channel()
                    )),
                }),
            );
        }
    }) else {
        return (
            StatusCode::OK,
            Json(ApiResponse {
                ok: true,
                data: Some(DetectFeishuBindSessionResponse {
                    matched: false,
                    session: None,
                    identity: None,
                    pending_resume: None,
                }),
                error: None,
            }),
        );
    };

    let session = match maybe_expire_channel_bind_session(&mut db, session) {
        Ok(session) => session,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ApiResponse {
                    ok: false,
                    data: None,
                    error: Some(format!(
                        "refresh {} bind session failed: {err}",
                        platform.channel()
                    )),
                }),
            );
        }
    };
    if session.status == "expired" {
        return (
            StatusCode::OK,
            Json(ApiResponse {
                ok: true,
                data: Some(DetectFeishuBindSessionResponse {
                    matched: false,
                    session: Some(channel_bind_session_response(&state, platform, session)),
                    identity: None,
                    pending_resume: None,
                }),
                error: None,
            }),
        );
    }

    if matches!(session.status.as_str(), "detected" | "bound")
        && (session.external_user_id.as_deref() != Some(external_user_id)
            || session.external_chat_id.as_deref() != Some(external_chat_id))
    {
        return crate::api_err(StatusCode::CONFLICT, "channel_binding_owner_conflict");
    }

    let session = if session.status == "bound" {
        session
    } else {
        let detected = match mark_pending_channel_bind_session_detected(
            &mut db,
            session.id,
            external_user_id,
            external_chat_id,
        ) {
            Ok(session) => session,
            Err(err) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(ApiResponse {
                        ok: false,
                        data: None,
                        error: Some(format!(
                            "detect {} bind session failed: {err}",
                            platform.channel()
                        )),
                    }),
                );
            }
        };
        match finalize_pending_channel_bind_session(&mut db, detected.id) {
            Ok(session) => session,
            Err(err) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(ApiResponse {
                        ok: false,
                        data: None,
                        error: Some(format!(
                            "finalize {} bind session failed: {err}",
                            platform.channel()
                        )),
                    }),
                );
            }
        }
    };

    let resume_user_key = session.user_key.clone();
    let session_response = channel_bind_session_response(&state, platform, session);
    drop(db);
    let identity = resolve_auth_identity_by_key(&state, &resume_user_key)
        .ok()
        .flatten();
    let pending_resume = match identity.as_ref() {
        Some(identity) => resume_pending_channel_request_after_bind(
            &state,
            platform.channel(),
            Some(external_user_id),
            Some(external_chat_id),
            &identity,
        )
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(
                "pending request resume after {} session bind failed: {error}",
                platform.channel()
            );
            None
        }),
        _ => None,
    };

    (
        StatusCode::OK,
        Json(ApiResponse {
            ok: true,
            data: Some(DetectFeishuBindSessionResponse {
                matched: true,
                session: Some(session_response),
                identity,
                pending_resume,
            }),
            error: None,
        }),
    )
}

async fn start_feishu_bind_session_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<StartFeishuBindSessionRequest>,
) -> (
    StatusCode,
    Json<ApiResponse<FeishuBindSessionStatusResponse>>,
) {
    start_channel_bind_session(state, headers, req, AgentAppChannel::Feishu).await
}

async fn start_lark_bind_session_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<StartFeishuBindSessionRequest>,
) -> (
    StatusCode,
    Json<ApiResponse<FeishuBindSessionStatusResponse>>,
) {
    start_channel_bind_session(state, headers, req, AgentAppChannel::Lark).await
}

async fn get_feishu_bind_session_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(session_id): AxumPath<i64>,
) -> (
    StatusCode,
    Json<ApiResponse<FeishuBindSessionStatusResponse>>,
) {
    get_channel_bind_session(state, headers, session_id, AgentAppChannel::Feishu).await
}

async fn get_lark_bind_session_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(session_id): AxumPath<i64>,
) -> (
    StatusCode,
    Json<ApiResponse<FeishuBindSessionStatusResponse>>,
) {
    get_channel_bind_session(state, headers, session_id, AgentAppChannel::Lark).await
}

async fn detect_feishu_bind_session_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<DetectFeishuBindSessionRequest>,
) -> (
    StatusCode,
    Json<ApiResponse<DetectFeishuBindSessionResponse>>,
) {
    if !has_channel_access(&state, &headers) {
        return crate::api_err(StatusCode::FORBIDDEN, "internal_channel_access_denied");
    }
    detect_channel_bind_session(state, req, AgentAppChannel::Feishu).await
}

async fn detect_lark_bind_session_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<DetectFeishuBindSessionRequest>,
) -> (
    StatusCode,
    Json<ApiResponse<DetectFeishuBindSessionResponse>>,
) {
    if !has_channel_access(&state, &headers) {
        return crate::api_err(StatusCode::FORBIDDEN, "internal_channel_access_denied");
    }
    detect_channel_bind_session(state, req, AgentAppChannel::Lark).await
}

async fn update_auth_key_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(key_id): AxumPath<i64>,
    Json(req): Json<UpdateAuthKeyRequest>,
) -> (StatusCode, Json<ApiResponse<Value>>) {
    let identity = match require_ui_identity(&state, &headers) {
        Ok(identity) => identity,
        Err(resp) => return resp,
    };
    if !identity.role.eq_ignore_ascii_case("admin") {
        return (
            StatusCode::FORBIDDEN,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: Some("only admin can update auth keys".to_string()),
            }),
        );
    }

    let role = req.role.as_deref();
    let role = role.map(str::trim).filter(|v| !v.is_empty());
    match update_auth_key_by_id(&state, key_id, role, req.enabled, &identity.user_key) {
        Ok(true) => (
            StatusCode::OK,
            Json(ApiResponse {
                ok: true,
                data: Some(json!({ "updated": true })),
                error: None,
            }),
        ),
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: Some("auth key not found".to_string()),
            }),
        ),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: Some(format!("update auth key failed: {err}")),
            }),
        ),
    }
}

async fn delete_auth_key_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(key_id): AxumPath<i64>,
) -> (StatusCode, Json<ApiResponse<Value>>) {
    let identity = match require_ui_identity(&state, &headers) {
        Ok(identity) => identity,
        Err(resp) => return resp,
    };
    if !identity.role.eq_ignore_ascii_case("admin") {
        return (
            StatusCode::FORBIDDEN,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: Some("only admin can delete auth keys".to_string()),
            }),
        );
    }

    match delete_auth_key_by_id(&state, key_id, &identity.user_key) {
        Ok(true) => (
            StatusCode::OK,
            Json(ApiResponse {
                ok: true,
                data: Some(json!({ "deleted": true })),
                error: None,
            }),
        ),
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: Some("auth key not found".to_string()),
            }),
        ),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: Some(format!("delete auth key failed: {err}")),
            }),
        ),
    }
}

async fn create_auth_key_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateAuthKeyRequest>,
) -> (StatusCode, Json<ApiResponse<Value>>) {
    let identity = match require_ui_identity(&state, &headers) {
        Ok(identity) => identity,
        Err(resp) => return resp,
    };
    if !identity.role.eq_ignore_ascii_case("admin") {
        return (
            StatusCode::FORBIDDEN,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: Some("only admin can create auth keys".to_string()),
            }),
        );
    }
    match create_auth_key(&state, req.role.as_str()) {
        Ok(user_key) => (
            StatusCode::OK,
            Json(ApiResponse {
                ok: true,
                data: Some(json!({ "user_key": user_key })),
                error: None,
            }),
        ),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: Some(format!("create auth key failed: {err}")),
            }),
        ),
    }
}

fn ui_auth_error(error_code: &'static str) -> (StatusCode, Json<ApiResponse<Value>>) {
    (
        StatusCode::UNAUTHORIZED,
        Json(ApiResponse {
            ok: false,
            data: Some(json!({
                "owner_layer": "ui_auth",
                "error_code": error_code,
                "status_code": error_code,
                "message_key": format!("clawd.ui.auth.{error_code}"),
            })),
            error: Some(error_code.to_string()),
        }),
    )
}

fn ui_auth_code_error<T>(error_code: &'static str) -> (StatusCode, Json<ApiResponse<T>>) {
    (
        StatusCode::UNAUTHORIZED,
        Json(ApiResponse {
            ok: false,
            data: None,
            error: Some(error_code.to_string()),
        }),
    )
}

pub(crate) fn require_ui_identity(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<AuthIdentity, (StatusCode, Json<ApiResponse<Value>>)> {
    let Some(raw_key) = crate::auth_key_from_headers(headers)
        .map(str::trim)
        .filter(|v| !v.is_empty())
    else {
        return Err(ui_auth_error("auth_key_required"));
    };
    match resolve_auth_identity_by_key(state, raw_key) {
        Ok(Some(identity)) => Ok(identity),
        Ok(None) => Err(ui_auth_error("auth_key_invalid")),
        Err(error) => {
            tracing::warn!(%error, "ui_auth_lookup_failed");
            Err(crate::api_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "auth_lookup_failed",
            ))
        }
    }
}

pub(crate) fn require_ui_admin(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<AuthIdentity, (StatusCode, Json<ApiResponse<Value>>)> {
    let identity = require_ui_identity(state, headers)?;
    if !identity.role.eq_ignore_ascii_case("admin") {
        return Err((
            StatusCode::FORBIDDEN,
            Json(ApiResponse {
                ok: false,
                data: Some(json!({
                    "error_code": "admin_required",
                    "message_key": "clawd.ui.auth.admin_required",
                })),
                error: Some("admin_required".to_string()),
            }),
        ));
    }
    Ok(identity)
}

#[derive(Debug, Deserialize)]
struct WebdInternalVerifyRequest {
    username: String,
    password: String,
}

#[derive(Debug, Deserialize)]
struct AdminWebdAccountRequest {
    username: String,
    password: String,
    #[serde(default)]
    key_id: Option<i64>,
    #[serde(default)]
    user_key: String,
}

async fn webd_internal_verify_login(
    State(state): State<AppState>,
    Json(req): Json<WebdInternalVerifyRequest>,
) -> (StatusCode, Json<ApiResponse<Value>>) {
    let verified = {
        let db = match state.core.db.get() {
            Ok(g) => g,
            Err(error) => {
                tracing::warn!(%error, "webd_auth_database_unavailable");
                return crate::api_err(StatusCode::INTERNAL_SERVER_ERROR, "auth_lookup_failed");
            }
        };
        verify_webd_password_login(&db, &req.username, &req.password)
    };
    match verified {
        Ok(Some(user_key)) => match resolve_auth_identity_by_key(&state, &user_key) {
            Ok(Some(identity)) => (
                StatusCode::OK,
                Json(ApiResponse {
                    ok: true,
                    data: Some(json!({
                        "user_key": user_key,
                        "role": identity.role,
                        "principal_id": identity.principal_id,
                    })),
                    error: None,
                }),
            ),
            Ok(None) => (
                StatusCode::UNAUTHORIZED,
                Json(ApiResponse {
                    ok: false,
                    data: None,
                    error: Some("invalid_credentials".to_string()),
                }),
            ),
            Err(error) => {
                tracing::warn!(%error, "webd_auth_identity_lookup_failed");
                crate::api_err(StatusCode::INTERNAL_SERVER_ERROR, "auth_lookup_failed")
            }
        },
        Ok(None) => (
            StatusCode::UNAUTHORIZED,
            Json(ApiResponse {
                ok: false,
                data: Some(json!({
                    "owner_layer": "webd_login",
                    "error_code": "invalid_credentials",
                    "status_code": "invalid_credentials",
                    "message_key": "clawd.webd.login.invalid_credentials",
                })),
                error: Some("invalid_credentials".to_string()),
            }),
        ),
        Err(error) => {
            tracing::warn!(%error, "webd_auth_password_lookup_failed");
            crate::api_err(StatusCode::INTERNAL_SERVER_ERROR, "auth_lookup_failed")
        }
    }
}

async fn admin_upsert_webd_account(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<AdminWebdAccountRequest>,
) -> (StatusCode, Json<ApiResponse<Value>>) {
    let identity = match require_ui_identity(&state, &headers) {
        Ok(id) => id,
        Err((status, Json(resp))) => {
            return (
                status,
                Json(ApiResponse {
                    ok: false,
                    data: None,
                    error: resp.error,
                }),
            );
        }
    };
    if !identity.role.eq_ignore_ascii_case("admin") {
        return (
            StatusCode::FORBIDDEN,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: Some("only admin can manage webd accounts".to_string()),
            }),
        );
    }
    let target_user_key = if let Some(key_id) = req.key_id {
        match get_auth_key_value_by_id(&state, key_id) {
            Ok(Some(user_key)) => user_key,
            Ok(None) => {
                return (
                    StatusCode::NOT_FOUND,
                    Json(ApiResponse {
                        ok: false,
                        data: None,
                        error: Some("auth key not found".to_string()),
                    }),
                );
            }
            Err(err) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(ApiResponse {
                        ok: false,
                        data: None,
                        error: Some(format!("load auth key failed: {err}")),
                    }),
                );
            }
        }
    } else {
        let user_key = req.user_key.trim().to_string();
        if user_key.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(ApiResponse {
                    ok: false,
                    data: None,
                    error: Some("key_id or user_key is required".to_string()),
                }),
            );
        }
        user_key
    };
    let db = match state.core.db.get() {
        Ok(g) => g,
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ApiResponse {
                    ok: false,
                    data: None,
                    error: Some("db lock poisoned".to_string()),
                }),
            );
        }
    };
    match upsert_webd_login_account(&db, &req.username, &req.password, &target_user_key) {
        Ok(()) => (
            StatusCode::OK,
            Json(ApiResponse {
                ok: true,
                data: Some(json!({ "updated": true })),
                error: None,
            }),
        ),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: Some(err.to_string()),
            }),
        ),
    }
}

fn public_auth_identity(identity: AuthIdentity) -> claw_core::types::PublicAuthIdentity {
    claw_core::types::PublicAuthIdentity {
        masked_user_key: mask_secret(&identity.user_key),
        principal_id: identity.principal_id,
        role: identity.role,
        user_id: identity.user_id,
        chat_id: identity.chat_id,
    }
}

async fn verify_ui_key(
    State(state): State<AppState>,
    Json(req): Json<UiKeyVerifyRequest>,
) -> (StatusCode, Json<ApiResponse<claw_core::types::PublicAuthIdentity>>) {
    match resolve_auth_identity_by_key(&state, &req.user_key) {
        Ok(Some(identity)) => (
            StatusCode::OK,
            Json(ApiResponse {
                ok: true,
                data: Some(public_auth_identity(identity)),
                error: None,
            }),
        ),
        Ok(None) => ui_auth_code_error("auth_key_invalid"),
        Err(error) => {
            tracing::warn!(%error, "ui_auth_lookup_failed");
            crate::api_err(StatusCode::INTERNAL_SERVER_ERROR, "auth_lookup_failed")
        }
    }
}

async fn auth_me(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> (StatusCode, Json<ApiResponse<claw_core::types::PublicAuthIdentity>>) {
    match require_ui_identity(&state, &headers) {
        Ok(identity) => (
            StatusCode::OK,
            Json(ApiResponse {
                ok: true,
                data: Some(public_auth_identity(identity)),
                error: None,
            }),
        ),
        Err((status, Json(resp))) => (
            status,
            Json(ApiResponse {
                ok: resp.ok,
                data: None,
                error: resp.error,
            }),
        ),
    }
}

fn has_channel_access(state: &AppState, headers: &HeaderMap) -> bool {
    headers
        .get(claw_core::channel_http::CHANNEL_ACCESS_HEADER)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            claw_core::channel_http::verify_channel_access(&state.skill_rt.workspace_root, value)
        })
}

async fn resolve_channel_binding(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<ResolveChannelBindingRequest>,
) -> (StatusCode, Json<ApiResponse<ResolveChannelBindingResponse>>) {
    if !has_channel_access(&state, &headers) {
        return crate::api_err(StatusCode::FORBIDDEN, "internal_channel_access_denied");
    }
    match resolve_channel_binding_identity(
        &state,
        &scoped_channel_name(req.channel, req.telegram_bot_name.as_deref()),
        req.external_user_id.as_deref(),
        req.external_chat_id.as_deref(),
    ) {
        Ok(identity) => (
            StatusCode::OK,
            Json(ApiResponse {
                ok: true,
                data: Some(ResolveChannelBindingResponse {
                    bound: identity.is_some(),
                    identity,
                }),
                error: None,
            }),
        ),
        Err(error) => {
            tracing::warn!(%error, "channel_auth_identity_lookup_failed");
            crate::api_err(StatusCode::INTERNAL_SERVER_ERROR, "auth_lookup_failed")
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FeishuWebLoginRequest {
    app_id: String,
    open_id: String,
}

async fn resolve_feishu_web_login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<FeishuWebLoginRequest>,
) -> (StatusCode, Json<ApiResponse<AuthIdentity>>) {
    let app_matches = state.channels.feishu_send_config.as_ref().is_some_and(|app| app.app_id == request.app_id);
    let id_valid = request.open_id.strip_prefix("ou_").is_some_and(|suffix| {
        !suffix.is_empty() && suffix.len() <= 128
            && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    });
    if !has_channel_access(&state, &headers) || !app_matches || !id_valid {
        return crate::api_err(StatusCode::FORBIDDEN, "feishu_web_login_denied");
    }
    match crate::repo::auth::resolve_unique_feishu_web_identity(&state, &request.open_id) {
        Ok(Some(identity)) => (
            StatusCode::OK,
            Json(ApiResponse { ok: true, data: Some(identity), error: None }),
        ),
        Ok(None) => crate::api_err(StatusCode::FORBIDDEN, "feishu_web_login_binding_required"),
        Err(error) => {
            tracing::warn!(%error, "feishu web identity lookup failed");
            crate::api_err(StatusCode::SERVICE_UNAVAILABLE, "feishu_web_login_unavailable")
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FeishuRetrySourceRequest {
    app_id: String,
    task_id: uuid::Uuid,
    open_id: String,
    chat_id: String,
}

fn feishu_retry_source(
    state: &AppState,
    principal: &AuthIdentity,
    request: &FeishuRetrySourceRequest,
) -> anyhow::Result<Option<Value>> {
    let db = state.core.db.get()?;
    let payload = db.query_row(
        "SELECT payload_json FROM tasks
         WHERE task_id = ?1 AND principal_id = ?2 AND user_id = ?3
           AND channel = 'feishu' AND external_user_id = ?4 AND external_chat_id = ?5
           AND kind = 'ask' AND status IN ('failed', 'timeout') AND COALESCE(claim_attempt, 0) = 0
         LIMIT 1",
        rusqlite::params![request.task_id.to_string(), principal.principal_id, principal.user_id, request.open_id, request.chat_id],
        |row| row.get::<_, String>(0),
    ).optional()?;
    let Some(payload) = payload.and_then(|payload| serde_json::from_str::<Value>(&payload).ok()) else {
        return Ok(None);
    };
    let ingress: claw_core::channel_ingress::ChannelIngressEnvelope =
        match payload.get("channel_ingress").cloned().and_then(|value| serde_json::from_value(value).ok()) {
            Some(ingress) => ingress,
            None => return Ok(None),
        };
    if ingress.account_id.as_deref() != Some(request.app_id.as_str())
        || ingress.feishu_reply_anchor.is_some()
        || !ingress.attachments.is_empty()
    {
        return Ok(None);
    }
    let Some(message_id) = ingress.message_id.as_deref().filter(|message_id| message_id.starts_with("om_")) else {
        return Ok(None);
    };
    let Some(text) = payload.get("text").and_then(Value::as_str).filter(|text| !text.trim().is_empty()) else {
        return Ok(None);
    };
    Ok(Some(json!({ "text": text, "message_id": message_id })))
}

async fn resolve_feishu_retry_source(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<FeishuRetrySourceRequest>,
) -> (StatusCode, Json<ApiResponse<Value>>) {
    let app_matches = state.channels.feishu_send_config.as_ref().is_some_and(|app| app.app_id == request.app_id);
    if !has_channel_access(&state, &headers) || !app_matches {
        return crate::api_err(StatusCode::FORBIDDEN, "feishu_retry_denied");
    }
    let identity = match require_ui_identity(&state, &headers) {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    match feishu_retry_source(&state, &identity, &request) {
        Ok(Some(source)) => crate::api_ok(source),
        Ok(None) => crate::api_err(StatusCode::CONFLICT, "feishu_task_retry_source_unavailable"),
        Err(error) => {
            tracing::warn!(%error, "feishu task retry source lookup failed");
            crate::api_err(StatusCode::SERVICE_UNAVAILABLE, "feishu_retry_unavailable")
        }
    }
}

async fn store_pending_channel_request_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<PendingChannelRequestStoreRequest>,
) -> (StatusCode, Json<ApiResponse<PendingChannelRequestStatus>>) {
    if !has_channel_access(&state, &headers) {
        return crate::api_err(StatusCode::FORBIDDEN, "internal_channel_access_denied");
    }
    match store_pending_channel_request(&state, &req) {
        Ok(status) => (
            StatusCode::OK,
            Json(ApiResponse {
                ok: true,
                data: Some(status),
                error: None,
            }),
        ),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: Some(error.to_string()),
            }),
        ),
    }
}

fn pending_attachment_revalidation_error(
    state: &AppState,
    request: &claw_core::types::SubmitTaskRequest,
) -> Option<&'static str> {
    let Ok(workspace_root) = std::fs::canonicalize(&state.skill_rt.workspace_root) else {
        return Some("pending_request_attachment_invalid");
    };
    for raw_path in request_attachment_paths(request) {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return Some("pending_request_attachment_missing");
        }
        let path = std::path::Path::new(trimmed);
        let candidate = if path.is_absolute() {
            path.to_path_buf()
        } else {
            state.skill_rt.workspace_root.join(path)
        };
        let Ok(canonical) = std::fs::canonicalize(candidate) else {
            return Some("pending_request_attachment_missing");
        };
        if !canonical.starts_with(&workspace_root) || !canonical.is_file() {
            return Some("pending_request_attachment_invalid");
        }
    }
    if let Some(ingress) = request.ingress.as_ref() {
        for attachment in &ingress.attachments {
            let Some(expected_size) = attachment.size else {
                continue;
            };
            let path = std::path::Path::new(attachment.path.trim());
            let candidate = if path.is_absolute() {
                path.to_path_buf()
            } else {
                state.skill_rt.workspace_root.join(path)
            };
            let Ok(actual_size) = std::fs::metadata(candidate).map(|metadata| metadata.len()) else {
                return Some("pending_request_attachment_missing");
            };
            if actual_size != expected_size {
                return Some("pending_request_attachment_changed");
            }
        }
    }
    None
}

async fn resume_pending_channel_request_after_bind(
    state: &AppState,
    binding_channel: &str,
    external_user_id: Option<&str>,
    external_chat_id: Option<&str>,
    identity: &AuthIdentity,
) -> anyhow::Result<Option<PendingChannelRequestStatus>> {
    let Some(candidate) = pending_channel_resume_candidate(
        state,
        binding_channel,
        external_user_id,
        external_chat_id,
    )? else {
        return Ok(None);
    };
    let Some(mut request) = candidate.request else {
        return Ok(Some(candidate.status));
    };
    if let Some(error_code) = pending_attachment_revalidation_error(state, &request) {
        return finish_pending_channel_resume(
            state,
            candidate.status.pending_request_id,
            None,
            Some(error_code),
        )
        .map(Some);
    }
    if request.ingress.as_ref().is_some_and(|ingress| !ingress.attachments.is_empty()) {
        let restored = {
            let (host, actor, pending) = (state.clone(), identity.clone(), request.clone());
            let (channel, user, chat) = (binding_channel.to_owned(), external_user_id.map(str::to_owned), external_chat_id.map(str::to_owned));
            tokio::task::spawn_blocking(move || pending_bound_files::restore_bound_files(
                &host, &channel, user.as_deref(), chat.as_deref(), &actor, &pending,
            )).await?
        };
        if let Err(code) = restored {
            return finish_pending_channel_resume(state, candidate.status.pending_request_id, None, Some(code)).map(Some);
        }
    }
    request.user_id = Some(identity.user_id);
    request.chat_id = Some(identity.chat_id);
    request.user_key = Some(identity.user_key.clone());
    let (status, Json(response)) = crate::submit_task(
        State(state.clone()),
        HeaderMap::new(),
        Json(request),
    )
    .await;
    if status.is_success() && response.ok {
        let task_id = response.data.map(|data: SubmitTaskResponse| data.task_id);
        return finish_pending_channel_resume(
            state,
            candidate.status.pending_request_id,
            task_id,
            task_id.is_none().then_some("pending_request_submit_missing_task"),
        )
        .map(Some);
    }
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        return finish_pending_channel_resume(
            state,
            candidate.status.pending_request_id,
            None,
            Some("pending_request_permission_changed"),
        )
        .map(Some);
    }
    let mut retryable = candidate.status;
    retryable.error_code = Some("pending_request_resume_retryable".to_string());
    Ok(Some(retryable))
}

async fn bind_channel_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<BindChannelKeyRequest>,
) -> (StatusCode, Json<ApiResponse<BindChannelKeyResponse>>) {
    if !has_channel_access(&state, &headers) {
        return crate::api_err(StatusCode::FORBIDDEN, "internal_channel_access_denied");
    }
    let binding_channel = scoped_channel_name(req.channel, req.telegram_bot_name.as_deref());
    match bind_channel_identity(
        &state,
        &binding_channel,
        req.external_user_id.as_deref(),
        req.external_chat_id.as_deref(),
        &req.user_key,
    ) {
        Ok(Some(identity)) => match resume_pending_channel_request_after_bind(
            &state,
            &binding_channel,
            req.external_user_id.as_deref(),
            req.external_chat_id.as_deref(),
            &identity,
        )
        .await
        {
            Ok(pending_resume) => (
                StatusCode::OK,
                Json(ApiResponse {
                    ok: true,
                    data: Some(BindChannelKeyResponse {
                        identity,
                        pending_resume,
                    }),
                    error: None,
                }),
            ),
            Err(error) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ApiResponse {
                    ok: false,
                    data: None,
                    error: Some(format!("pending channel resume failed: {error}")),
                }),
            ),
        },
        Ok(None) => ui_auth_code_error("auth_key_invalid"),
        Err(err) if err.to_string() == "channel_binding_owner_conflict" => {
            crate::api_err(StatusCode::CONFLICT, "channel_binding_owner_conflict")
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: Some(format!("bind channel key failed: {err}")),
            }),
        ),
    }
}

#[cfg(test)]
#[path = "auth_feishu_bind_tests.rs"]
mod pending_request_tests;

#[cfg(test)]
#[path = "channel_registration_race_tests.rs"]
mod channel_registration_race_tests;
