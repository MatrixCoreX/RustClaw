use super::{
    header, session_cookie_names, webd_error_response, HeaderMap, Request, Response, State,
    StatusCode, AUTH_KEY_HEADER, WEBD_CSRF_HEADER,
};
use axum::middleware::Next;

// Inspect all values before any session lookup or header projection. A reverse
// proxy can deliver repeated fields separately or comma-join them.
fn unambiguous(headers: &HeaderMap, cookie: &str) -> bool {
    for name in [
        AUTH_KEY_HEADER,
        WEBD_CSRF_HEADER,
        "authorization",
        "origin",
        "host",
        "content-type",
        "x-forwarded-proto",
    ] {
        let mut values = headers.get_all(name).iter();
        if let Some(first) = values.next() {
            if values.next().is_some() || first.to_str().map_or(true, |value| value.contains(',')) {
                return false;
            }
        }
    }
    // The secure and loopback names may both be present during migration.
    let names = session_cookie_names(cookie);
    let mut present = [false; 2];
    for value in headers.get_all(header::COOKIE) {
        let Ok(raw) = value.to_str() else {
            return false;
        };
        for pair in raw.split(';') {
            if let Some((name, _)) = pair.split_once('=') {
                if let Some(i) = names.iter().position(|expected| expected == name.trim()) {
                    if std::mem::replace(&mut present[i], true) {
                        return false;
                    }
                }
            }
        }
    }
    true
}

pub(super) async fn guard(State(cookie): State<String>, req: Request, next: Next) -> Response {
    if !unambiguous(req.headers(), &cookie) {
        return webd_error_response(StatusCode::BAD_REQUEST, "webd_ambiguous_headers", None);
    }
    next.run(req).await
}

#[cfg(test)]
#[path = "request_identity_tests.rs"]
mod tests;
