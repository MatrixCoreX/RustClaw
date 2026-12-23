use super::*;

fn score(lexical: f64, semantic: f64, final_score: f64) -> SearchScore {
    SearchScore {
        lexical,
        semantic,
        final_score,
        rerank: final_score,
        freshness: 0.0,
        authority: 1.0,
    }
}

#[test]
fn confident_winner_suppresses_only_weak_tail() {
    let top = score(0.98, 0.54, 0.85);
    assert!(!keep(&top, &score(0.0, 0.49, 0.37)));
    assert!(keep(&top, &score(0.0, 0.80, 0.60)));
    assert!(keep(&top, &score(0.64, 0.5, 0.59)));
    assert!(keep(&top, &score(0.59, 0.74, 0.64)));
    assert!(keep(&score(0.0, 0.81, 0.60), &score(0.0, 0.4, 0.30)));
    assert!(keep(&score(0.64, 0.81, 0.70), &score(0.3, 0.4, 0.33)));
}
