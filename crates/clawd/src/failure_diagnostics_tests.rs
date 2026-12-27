use super::*;
#[test]
fn resilience_failure_cause_does_not_leak_untrusted_fields() {
    let envelope = json!({"failure_detail":{"phase":"execution","source_error_code":"provider_rate_limited","secret":"hidden","source_retryable":false}});
    let safe = project(&envelope, &Value::Null).unwrap();
    assert_eq!(safe["category"], "provider");
    assert_eq!(safe["source_retryable"], false);
    assert!(safe.get("secret").is_none());
    assert!(project(
        &json!({"failure_detail":{"phase":"answer","source_error_code":"malicious"}}),
        &Value::Null
    )
    .is_none());
}
