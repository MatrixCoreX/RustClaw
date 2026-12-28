use super::*;

#[test]
fn prefix_and_private_tail_remain_visible_when_cancelled_or_modified() {
    let mut original: ReadHistory<String> = vec!["before".to_string()].into();
    original.freeze();
    let mut left = original.clone();
    let right = original.clone();
    assert_eq!(left[0].as_ptr(), right[0].as_ptr());
    left.push("new".to_string());
    assert_eq!(&left[..], ["before", "new"]);
    left.push("later".to_string());
    assert_eq!(left.len(), 3);
    left[0] = "changed".to_string();
    assert_eq!(right[0], "before");
    original.append_since(&right, left);
    drop(right);
    assert_eq!(&original[..], ["before", "new", "later"]);
    original.freeze();
    original.push("again".into());
    original.thaw();
    assert_eq!(&original[..], ["before", "new", "later", "again"]);
}

#[test]
fn no_unmodified_sibling_can_see_the_next_branch_or_parent_merge() {
    let mut root = super::super::LoopState::new();
    root.history_compact.push("old".into());
    let snapshot = root.read_baseline();
    let mut first = snapshot.clone();
    let second = snapshot.clone();
    first.history_compact.push("first".into());
    assert!(first
        .history_compact
        .prefix
        .as_ref()
        .unwrap()
        .contiguous
        .get()
        .is_none());
    root.history_compact
        .append_since(&snapshot.history_compact, first.history_compact);
    assert_eq!(second.history_compact.len(), 1);
    assert_eq!(root.history_compact.len(), 2);
}

#[test]
fn split_history_scans_and_serializes_without_copying_the_prefix() {
    let mut values: ReadHistory<String> = vec!["a".to_owned(), "b".to_owned()].into();
    values.freeze();
    let old = values.clone();
    values.push("c".to_owned());
    values.push("d".to_owned());
    assert_eq!(values.last().unwrap(), "d");
    let mut it = values.iter();
    assert_eq!(it.next().unwrap(), "a");
    assert_eq!(it.next_back().unwrap(), "d");
    assert_eq!(it.len(), 2);
    assert_eq!(it.rposition(|v| v == "c"), Some(1));
    assert_eq!(it.next().unwrap(), "b");
    assert_eq!(it.next_back(), None);
    assert_eq!(values.to_vec(), ["a", "b", "c", "d"]);
    assert_eq!(
        serde_json::json!(values),
        serde_json::json!(["a", "b", "c", "d"])
    );
    assert!(values.prefix.as_ref().unwrap().contiguous.get().is_none());
    assert_eq!(old.last().unwrap(), "b");
}

#[test]
fn joining_a_materialized_child_moves_only_entries_after_the_original_length() {
    let mut root: ReadHistory<String> = vec!["old".to_owned()].into();
    root.freeze();
    let base = root.clone();
    let mut modified = base.clone();
    modified[0] = "private".to_owned();
    modified.push("new".to_owned());
    let buffer = modified.last().unwrap().as_ptr();
    root.append_since(&base, modified);
    let mut shortened = base.clone();
    shortened.clear();
    root.append_since(&base, shortened);
    drop(base);
    root.thaw();
    assert_eq!(&root[..], ["old", "new"]);
    assert_eq!(root[1].as_ptr(), buffer);
}
