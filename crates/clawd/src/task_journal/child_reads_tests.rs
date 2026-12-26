use super::*;

#[test]
fn matches_only_unambiguous_observed_fields_without_raw_contents() {
    let expected = json!({"version":"0.2.0","build":12});
    let fields = expected.as_object().unwrap();
    let hits = matching_fields(
        "65|[workspace.package]\n66|version = \"0.2.0\"\n67|secret = \"private\"",
        65,
        fields,
    );
    assert_eq!(
        hits,
        vec![json!({"field":"version","line":66,"section":"workspace.package"})]
    );
    assert!(matching_fields("1|build = 12\n2|build = 13", 1, fields).is_empty());
    assert!(matching_fields("1|build = 12", 2, fields).is_empty());
    assert!(matching_fields("1|build = 13", 1, fields).is_empty());
    assert_eq!(matching_fields("1|  \"build\": 12,", 1, fields).len(), 1);
}
