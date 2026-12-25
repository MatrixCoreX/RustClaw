use super::*;
#[test]
fn forecasts_require_fresh_sustained_consumption() {
    let mut h = History::default();
    let mb = 1024 * 1024u64;
    h.warning = 170 * mb;
    h.critical = 110 * mb;
    for i in 0..30 {
        h.sample(i * 60, (200 - i) * mb, 300 * mb);
    }
    assert!(h.rate().is_none());
    h.sample(1800, 170 * mb, 300 * mb);
    assert_eq!(h.rate(), Some(60 * mb));
    let result = h.summary("system", 1800).unwrap();
    assert_eq!(result["warning_seconds"], 0);
    assert_eq!(result["critical_seconds"], 3600);
    assert!(h.summary("system", 2000).is_none());
    h.sample(2100, 170 * mb, 300 * mb);
    assert!(h.rate().is_none());
}
#[test]
fn one_download_is_not_a_trend() {
    let mut h = History::default();
    for i in 0..=30 {
        h.sample(i * 60, if i < 8 { 100 } else { 10 }, 200);
    }
    assert_eq!(h.rate(), Some(0));
    h.sample(1860, 10, 500);
    assert!(h.rate().is_none());
}
