use super::*;

#[test]
fn nni_c2c_only_public_listing_requests() {
    let filter = json!({"asset":"USD","country":"CN","city":"广州","before":3});
    assert_eq!(destination("list", &filter), Some("assets/c2c/list"));
    assert!(destination("list", &json!({"asset":"AIC"})).is_none());
    assert!(destination("list", &json!({"asset":"USD","privateKey":"x"})).is_none());
    assert!(destination("../transfer", &filter).is_none());
    let id = "c".repeat(32);
    assert_eq!(
        destination("detail", &json!({"id":id})),
        Some("assets/c2c/detail")
    );
    let mut signed = json!({"action":"nni_c2c_withdraw","id":id});
    let envelope = |v: &Value| json!({"payload":v.to_string(),"signature":"1".repeat(128)});
    assert_eq!(
        destination("withdraw", &envelope(&signed)),
        Some("assets/c2c/withdraw")
    );
    assert!(destination("publish", &envelope(&signed)).is_none());
    signed["secret"] = json!("x");
    assert!(destination("withdraw", &envelope(&signed)).is_none());
}
