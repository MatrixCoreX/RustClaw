use axum::extract::Query;
use axum::response::Redirect;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use claw_core::channel_http::{channel_control_post, core_api_client_builder};
use claw_core::types::{ApiResponse, AuthIdentity};
use reqwest::Url;

use super::session_login::{issue_login_session, LoginIdentity};
use super::*;

const AUTH_ENDPOINT: &str = "https://accounts.feishu.cn/open-apis/authen/v1/authorize";
const TOKEN_ENDPOINT: &str = "https://open.feishu.cn/open-apis/authen/v2/oauth/token";
const USER_ENDPOINT: &str = "https://open.feishu.cn/open-apis/authen/v1/user_info";
const STATE_COOKIE: &str = "__Host-agent-feishu-login";
const TTL: u64 = 300;
const MAX_PENDING: usize = 512;

pub(super) struct FeishuLogin {
    app_id: String,
    app_secret: String,
    tenant_key: String,
    console: Url,
    callback: Url,
    pending: Mutex<HashMap<String, PendingLogin>>,
    provider_client: reqwest::Client,
    core_client: reqwest::Client,
}

struct PendingLogin {
    expires: u64,
    verifier: String,
    task_id: Option<Uuid>,
}

#[derive(Deserialize)]
pub(super) struct StartQuery {
    task: Option<Uuid>,
}

#[derive(Deserialize)]
pub(super) struct CallbackQuery {
    state: Option<String>,
    code: Option<String>,
}

fn checked_console(value: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    (url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

fn state_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn valid_state(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn state_cookie_value(value: &str, max_age: u64) -> HeaderValue {
    HeaderValue::from_str(&format!(
        "{STATE_COOKIE}={value}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age={max_age}"
    ))
    .expect("validated state cookie")
}

fn read_state_cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|header| header.to_str().ok())
        .flat_map(|cookie| cookie.split(';'))
        .filter_map(|chunk| chunk.trim().split_once('='))
        .find_map(|(name, value)| (name == STATE_COOKIE).then_some(value))
        .filter(|value| valid_state(value))
}

impl FeishuLogin {
    pub(super) fn from_environment() -> Option<Self> {
        let get = |key| {
            std::env::var(key)
                .ok()
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let console = get("FEISHU_WEB_CONSOLE_URL")?;
        let result = Self::new(
            get("FEISHU_APP_ID").unwrap_or_default(),
            get("FEISHU_APP_SECRET").unwrap_or_default(),
            get("FEISHU_WEB_TENANT_KEY").unwrap_or_default(),
            &console,
        );
        if result.is_none() {
            tracing::warn!("feishu web login is unavailable due to incomplete configuration");
        }
        result
    }

    fn new(app_id: String, app_secret: String, tenant_key: String, console: &str) -> Option<Self> {
        let console = checked_console(console)?;
        if !app_id.starts_with("cli_") || app_secret.is_empty() || tenant_key.is_empty() {
            return None;
        }
        let callback = console.join("/webd/feishu/callback").ok()?;
        let provider_client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .ok()?;
        let core_client = core_api_client_builder()
            .timeout(Duration::from_secs(10))
            .build()
            .ok()?;
        Some(Self {
            app_id,
            app_secret,
            tenant_key,
            console,
            callback,
            pending: Mutex::default(),
            provider_client,
            core_client,
        })
    }

    fn begin(&self, now: u64, task_id: Option<Uuid>) -> Option<(String, Url)> {
        let mut pending = self.pending.lock().ok()?;
        pending.retain(|_, entry| entry.expires > now);
        if pending.len() >= MAX_PENDING {
            return None;
        }
        let token = state_token();
        let verifier = state_token();
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let mut url = Url::parse(AUTH_ENDPOINT).ok()?;
        url.query_pairs_mut()
            .append_pair("client_id", &self.app_id)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", self.callback.as_str())
            .append_pair("scope", "contact:user.base:readonly")
            .append_pair("state", &token)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("target_tenant", &self.tenant_key);
        pending.insert(
            session_id_digest(&token),
            PendingLogin {
                expires: now.saturating_add(TTL),
                verifier,
                task_id,
            },
        );
        Some((token, url))
    }

    fn consume(&self, now: u64, state: &str, cookie: &str) -> Option<PendingLogin> {
        if !valid_state(state) || session_id_digest(state) != session_id_digest(cookie) {
            return None;
        }
        self.pending
            .lock()
            .ok()?
            .remove(&session_id_digest(state))
            .filter(|entry| entry.expires > now)
    }

    async fn fetch_open_id(&self, code: &str, verifier: &str) -> Result<String, ()> {
        let token: Value = self
            .provider_client
            .post(TOKEN_ENDPOINT)
            .json(&json!({
                "grant_type": "authorization_code", "client_id": self.app_id,
                "client_secret": self.app_secret, "code": code,
                "redirect_uri": self.callback.as_str(), "code_verifier": verifier,
            }))
            .send()
            .await
            .map_err(|_| ())?
            .error_for_status()
            .map_err(|_| ())?
            .json()
            .await
            .map_err(|_| ())?;
        let access_token = token
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty() && value.len() <= 8192)
            .ok_or(())?;
        if token.get("code").and_then(Value::as_i64) != Some(0) {
            return Err(());
        }
        let user: Value = self
            .provider_client
            .get(USER_ENDPOINT)
            .bearer_auth(access_token)
            .send()
            .await
            .map_err(|_| ())?
            .error_for_status()
            .map_err(|_| ())?
            .json()
            .await
            .map_err(|_| ())?;
        self.validate_provider_identity(&user)
    }

    fn validate_provider_identity(&self, value: &Value) -> Result<String, ()> {
        if value.get("code").and_then(Value::as_i64) != Some(0)
            || value.pointer("/data/tenant_key").and_then(Value::as_str)
                != Some(self.tenant_key.as_str())
        {
            return Err(());
        }
        value
            .pointer("/data/open_id")
            .and_then(Value::as_str)
            .filter(|open_id| open_id.starts_with("ou_") && open_id.len() <= 131)
            .map(str::to_owned)
            .ok_or(())
    }

    async fn resolve_binding(&self, upstream: &str, open_id: &str) -> Result<AuthIdentity, ()> {
        let url = format!(
            "{}/v1/internal/channel/feishu/web-login",
            upstream.trim_end_matches('/')
        );
        let response: ApiResponse<AuthIdentity> = channel_control_post(&self.core_client, &url)
            .json(&json!({"app_id": self.app_id, "open_id": open_id}))
            .send()
            .await
            .map_err(|_| ())?
            .error_for_status()
            .map_err(|_| ())?
            .json()
            .await
            .map_err(|_| ())?;
        response.data.filter(|_| response.ok).ok_or(())
    }

    fn console_destination(&self, task_id: Option<Uuid>) -> Url {
        let mut destination = self.console.clone();
        destination
            .query_pairs_mut()
            .append_pair("signin", "feishu");
        if let Some(task_id) = task_id {
            destination
                .query_pairs_mut()
                .append_pair("page", "tasks")
                .append_pair("task", &task_id.to_string());
        }
        destination
    }
}

pub(super) async fn start(
    State(state): State<AppState>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    Query(input): Query<StartQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(login) = state.feishu_login.as_ref() else {
        return webd_error_response(StatusCode::NOT_FOUND, "feishu_web_login_disabled", None);
    };
    if !request_uses_https(&headers, address, state.forward_x_forwarded) {
        return webd_error_response(StatusCode::UPGRADE_REQUIRED, "webd_https_required", None);
    }
    if let Err(rejection) = state
        .request_limits
        .validate_headers(&headers, RequestClass::Login)
    {
        return request_envelope_error_response(rejection, None);
    }
    let client_ip = login_client_ip(&headers, address, state.forward_x_forwarded);
    let _lease = match state.request_limits.try_acquire(
        client_ip,
        None,
        RequestClass::Login,
        now_unix_secs(),
    ) {
        Ok(lease) => lease,
        Err(rejection) => return request_limit_response(rejection, None),
    };
    let Some((cookie, redirect)) = login.begin(now_unix_secs(), input.task) else {
        return webd_error_response(StatusCode::TOO_MANY_REQUESTS, "feishu_web_login_busy", None);
    };
    let mut response = Redirect::to(redirect.as_str()).into_response();
    response
        .headers_mut()
        .append(header::SET_COOKIE, state_cookie_value(&cookie, TTL));
    apply_security_headers(&mut response);
    with_no_store(response)
}

pub(super) async fn callback(
    State(state): State<AppState>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    Query(input): Query<CallbackQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(login) = state.feishu_login.as_ref() else {
        return webd_error_response(StatusCode::NOT_FOUND, "feishu_web_login_disabled", None);
    };
    if !request_uses_https(&headers, address, state.forward_x_forwarded) {
        return webd_error_response(StatusCode::UPGRADE_REQUIRED, "webd_https_required", None);
    }
    if let Err(rejection) = state
        .request_limits
        .validate_headers(&headers, RequestClass::Login)
    {
        return request_envelope_error_response(rejection, None);
    }
    let client_ip = login_client_ip(&headers, address, state.forward_x_forwarded);
    let _lease = match state.request_limits.try_acquire(
        client_ip,
        None,
        RequestClass::Login,
        now_unix_secs(),
    ) {
        Ok(lease) => lease,
        Err(rejection) => return request_limit_response(rejection, None),
    };
    let failure = || webd_error_response(StatusCode::FORBIDDEN, "feishu_web_login_denied", None);
    let Some(cookie) = read_state_cookie(&headers) else {
        return failure();
    };
    let Some(pending) = input
        .state
        .as_deref()
        .and_then(|state| login.consume(now_unix_secs(), state, cookie))
    else {
        return failure();
    };
    let Some(code) = input
        .code
        .filter(|value| !value.is_empty() && value.len() <= 1024)
    else {
        return failure();
    };
    let Ok(open_id) = login.fetch_open_id(&code, &pending.verifier).await else {
        return failure();
    };
    let Ok(identity) = login.resolve_binding(&state.upstream, &open_id).await else {
        return failure();
    };
    let username = format!("feishu-{}", &session_id_digest(&open_id)[..16]);
    let response = issue_login_session(
        &state,
        &headers,
        client_ip,
        true,
        LoginIdentity {
            username,
            user_key: identity.user_key,
            role: identity.role,
        },
    );
    let Some(cookie) = response.headers().get(header::SET_COOKIE).cloned() else {
        return failure();
    };
    let destination = login.console_destination(pending.task_id);
    let mut redirect = Redirect::to(destination.as_str()).into_response();
    redirect.headers_mut().append(header::SET_COOKIE, cookie);
    redirect
        .headers_mut()
        .append(header::SET_COOKIE, state_cookie_value("", 0));
    apply_security_headers(&mut redirect);
    with_no_store(redirect)
}

#[cfg(test)]
#[path = "feishu_login_tests.rs"]
mod tests;
