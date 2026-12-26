use super::IndexedRecall;
use std::sync::Mutex;

// Retrieval passes, not user requests. A hybrid request can perform both passes.
#[derive(Default, serde::Serialize)]
struct Totals {
    passes: u64,
    nonempty: u64,
    knowledge: u64,
    vector_fallbacks: u64,
}
static TOTALS: Mutex<Totals> = Mutex::new(Totals {
    passes: 0,
    nonempty: 0,
    knowledge: 0,
    vector_fallbacks: 0,
});

pub(super) fn record(r: IndexedRecall) -> IndexedRecall {
    let kb = !r.knowledge_docs.is_empty();
    let any = kb
        || !r.similar_triggers.is_empty()
        || !r.relevant_facts.is_empty()
        || !r.recent_related_events.is_empty()
        || !r.assistant_results.is_empty()
        || !r.unfinished_goals.is_empty();
    let mut totals = TOTALS.lock().unwrap_or_else(|e| e.into_inner());
    totals.passes += 1;
    totals.nonempty += u64::from(any);
    totals.knowledge += u64::from(kb);
    r
}

pub(crate) fn snapshot() -> serde_json::Value {
    serde_json::json!(&*TOTALS.lock().unwrap_or_else(|e| e.into_inner()))
}

pub(super) fn note_vector_fallback() {
    let mut totals = TOTALS.lock().unwrap_or_else(|e| e.into_inner());
    totals.vector_fallbacks = totals.vector_fallbacks.saturating_add(1);
}
