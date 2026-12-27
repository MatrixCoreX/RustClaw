use super::*;
#[test]
fn resilience_wait_budget_preserves_early_retry_and_limits_sustained_pressure() {
    let low = json!({"memory":{"required_bytes":10,"available_bytes":11,"safety_reserve_bytes":2}});
    assert_eq!(budget(1, 15, None, Some(&low)).0, 15);
    assert_eq!(budget(5, 30, None, None).0, 30);
    assert_eq!(budget(5, 30, None, Some(&low)).0, 60);
    assert_eq!(budget(5, 30, Some(65 * MIB), None).0, 120);
    assert_eq!(budget(21, 30, None, None).0, 120);
    // The five-minute tier ends just before the 40th admission.
    assert_eq!(budget(39, 30, Some(65 * MIB), None).0, 300);
    assert_eq!(budget(u32::MAX, 30, Some(65 * MIB), None).0, 900);
    assert_eq!(budget(40, 600, None, Some(&low)).0, 600);
    let (delay, info) = budget(100, 600, None, Some(&low));
    assert_eq!(delay, 900);
    assert_eq!(info["next_retry_seconds"], delay);
    assert_eq!(info["base_seconds"], 600);
    assert_eq!(info["extended_backoff"], true);
    assert_eq!(budget(100, 1200, None, Some(&low)).0, 1200);
}

#[test]
fn repeated_large_waits_are_bounded_without_changing_normal_admission() {
    let large = Some(64 * MIB);
    assert_eq!(budget(39, 30, large, None).0, 300);
    assert_eq!(budget(40, 30, large, None).0, 600);
    assert_eq!(budget(60, 30, large, None).0, 900);
    assert_eq!(budget(u32::MAX, 30, large, None).0, 900);
    assert_eq!(budget(60, 1200, large, None).0, 1200);
    assert_eq!(budget(60, 30, None, None).0, 120);
    assert_eq!(budget(1, 15, large, None).0, 15);
}
