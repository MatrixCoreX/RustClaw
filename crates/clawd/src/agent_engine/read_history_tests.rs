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
    original.append_since(&right, &left);
    drop(left);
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
    root.history_compact
        .append_since(&snapshot.history_compact, &first.history_compact);
    assert_eq!(second.history_compact.len(), 1);
    assert_eq!(root.history_compact.len(), 2);
    assert!(first
        .history_compact
        .prefix
        .as_ref()
        .unwrap()
        .contiguous
        .get()
        .is_none());
}
