//! Trim the weak tail only when the first ranked hit has strong lexical support.
//! Do not lower the user's score floor or drop competing high-confidence sources.
use super::{SearchHit, SearchScore};
use std::collections::HashSet;

fn keep(best: &SearchScore, other: &SearchScore) -> bool {
    best.lexical < 0.70
        || best.final_score < 0.65
        || other.final_score >= best.final_score * 0.75
        || other.lexical >= 0.60
        || other.semantic >= 0.75
}

pub(super) fn refine(hits: &mut Vec<SearchHit>) {
    let Some(best) = hits.first().map(|hit| hit.score.clone()) else {
        return;
    };
    let mut seen = HashSet::new();
    hits.retain(|hit| {
        // Equal passages in different documents or locations remain independent citations.
        keep(&best, &hit.score) && seen.insert((hit.document_id.clone(), hit.chunk_ids.clone()))
    });
}

#[cfg(test)]
#[path = "context_filter_tests.rs"]
mod tests;
