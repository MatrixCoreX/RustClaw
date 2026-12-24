use super::*;

#[test]
fn repeated_identity_fields_are_rejected_before_dispatch() {
    for field in [
        AUTH_KEY_HEADER,
        WEBD_CSRF_HEADER,
        "origin",
        "authorization",
        "x-forwarded-proto",
        "host",
        "content-type",
    ] {
        let mut h = HeaderMap::new();
        h.append(field, "single".parse().unwrap());
        assert!(unambiguous(&h, "sid"));
        h.append(field, "second".parse().unwrap());
        assert!(!unambiguous(&h, "sid"));
        h.insert(field, "first, second".parse().unwrap());
        assert!(!unambiguous(&h, "sid"));
    }
}

#[test]
fn cookies_may_be_split_but_each_session_name_is_unique() {
    let mut h = HeaderMap::new();
    h.append(header::COOKIE, "lang=en; sid=x".parse().unwrap());
    h.append(
        header::COOKIE,
        format!("{}=y", session_cookie_names("sid")[1])
            .parse()
            .unwrap(),
    );
    assert!(unambiguous(&h, "sid"));
    h.append(header::COOKIE, "sid=x".parse().unwrap());
    assert!(!unambiguous(&h, "sid"));
    h.insert(header::COOKIE, "sid=x; sid=y".parse().unwrap());
    assert!(!unambiguous(&h, "sid"));
}
