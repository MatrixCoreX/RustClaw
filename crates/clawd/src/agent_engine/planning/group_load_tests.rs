use super::*;
#[test]
fn catalog_parameters_survive_native_decoding() {
    let decode = |arguments| {
        action_from_native_capability_group_load(&ModelToolCall {
            id: "t".into(),
            name: "load_capability_groups".into(),
            arguments,
        })
    };
    let AgentAction::CallTool { args, .. } =
        decode(json!({"op":"search","query":"q","expand_top":2})).unwrap()
    else {
        panic!()
    };
    assert_eq!(args["expand_top"], 2);
    for bad in [json!(false), json!("unsupported"), Value::Null] {
        assert!(decode(json!({"op":bad, "groups":["a"]})).is_err());
    }
    let AgentAction::CallTool { args, .. } = decode(json!({"groups":["a","b","a"]})).unwrap()
    else {
        panic!()
    };
    assert_eq!(args["groups"], json!(["a", "b"]));
    for invalid in [0, 4] {
        assert!(decode(json!({"op":"search","query":"q","expand_top":invalid})).is_err());
    }
    assert!(decode(json!({"groups":["a","b"],"exclusive_namespace":"private"})).is_err());
}
