use super::super::step_output_excerpt_for_journal;
use serde_json::{json, Value};

#[test]
fn structured_listing_journal_preserves_selected_order_and_page_counts() {
    let mut contract = crate::IntentOutputContract::default();
    contract.selection.structured_field_selector = Some("names,count".into());
    let mut source = json!({
        "action":"inventory_dir", "names":["z","a","b"],
        "names_by_kind":{"files":["z","b"],"dirs":["a"],"other":[]},
        "returned_entries":3, "total_entries":11, "counts":{"total":3}
    });
    for count in [None, Some(3)] {
        if let Some(count) = count {
            source["count"] = json!(count);
        }
        let output = json!({"extra":source}).to_string();
        let compact: Value =
            serde_json::from_str(&step_output_excerpt_for_journal(&output, Some(&contract)))
                .unwrap();
        assert_eq!(compact["extra"]["names"], source["names"]);
        assert_eq!(compact["extra"]["returned_entries"], 3);
        assert_eq!(compact["extra"]["total_entries"], 11);
        assert_eq!(compact["extra"].get("count"), source.get("count"));
    }
    source.as_object_mut().unwrap().remove("names");
    let compact: Value = serde_json::from_str(&step_output_excerpt_for_journal(
        &source.to_string(),
        Some(&contract),
    ))
    .unwrap();
    assert!(compact["extra"].get("names").is_none());
}
