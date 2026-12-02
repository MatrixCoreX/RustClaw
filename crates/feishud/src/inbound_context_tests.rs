use super::*;
use serde_json::json;

#[test]
fn bot_mention_requires_the_actual_provider_identity() {
    let mut body = json!({"event":{"message":{
        "content":"@ou_bot",
        "mentions":[{"id":{"open_id":"ou_other"}, "name":"ou_bot"}]
    }}});
    assert!(!bot_mentioned(&body, "ou_bot"));
    body["event"]["message"]["mentions"][0]["id"]["open_id"] = json!("ou_bot");
    assert!(bot_mentioned(&body, "ou_bot"));
}

#[test]
fn quote_and_forward_require_the_requested_message_in_the_same_chat() {
    let response = json!({"data":{"items":[
        {"message_id":"om_root","chat_id":"oc_chat","msg_type":"text",
         "body":{"content":"{\"text\":\"root\"}"}},
        {"message_id":"om_child","upper_message_id":"om_root","msg_type":"text",
         "body":{"content":"{\"text\":\"forwarded\"}"}},
        {"message_id":"om_other","chat_id":"oc_other","msg_type":"text",
         "body":{"content":"{\"text\":\"unrelated\"}"}}
    ]}});
    assert_eq!(context_text(&response, "om_root", "oc_chat", false), "root");
    assert_eq!(
        context_text(&response, "om_root", "oc_chat", true),
        "root\nforwarded"
    );
    assert!(context_text(&response, "om_root", "oc_other", true).is_empty());
}

#[test]
fn localized_post_retains_ordered_distinct_image_keys() {
    let post = json!({"zh_cn":{"title":"图文","content":[
        [{"tag":"img","image_key":"img_one"},{"tag":"img","image_key":"img_one"}],
        [{"tag":"img","image_key":"img_../../not-allowed"},{"tag":"img","image_key":"img_two"}]
    ]}});
    assert_eq!(message_text::post_image_keys(&post), ["img_one", "img_two"]);
    assert_eq!(
        message_text::message_text("post", &post).as_deref(),
        Some("图文")
    );
}
