use super::{Connection, HashSet, RetrievalRow, RETRIEVAL_SOURCE_KB_DOC};
use rusqlite::params;

// Negative feedback is a temporary rank signal for that exact revision.
// Suppression and correction still belong to the canonical memory lifecycle.
pub(super) fn lowered_ids(
    db: &Connection,
    owner: &str,
    now: i64,
) -> rusqlite::Result<HashSet<i64>> {
    let cutoff = now.saturating_sub(7 * 86400);
    let has_feedback: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM memory_retrieval_feedback
        WHERE principal_id=?1 AND feedback_kind='irrelevant' AND created_at_ts BETWEEN ?2 AND ?3)",
        params![owner, cutoff, now],
        |r| r.get(0),
    )?;
    if !has_feedback {
        return Ok(HashSet::new());
    }
    let mut stmt=db.prepare_cached("WITH recent AS (SELECT memory_id,expected_revision FROM memory_retrieval_feedback
        WHERE principal_id=?1 AND feedback_kind='irrelevant' AND created_at_ts BETWEEN ?2 AND ?3
        ORDER BY created_at_ts DESC LIMIT 256)
        SELECT i.id FROM recent r JOIN memory_facts f ON f.principal_id=?1 AND f.memory_id=r.memory_id
        AND f.row_revision=r.expected_revision JOIN memory_retrieval_index i ON i.principal_id=?1
        AND i.source_kind='memory_fact' AND i.source_ref IN ('memory_fact:'||f.id,CAST(f.id AS TEXT),f.memory_id)
        UNION ALL
        SELECT i.id FROM recent r JOIN memories m ON m.principal_id=?1 AND m.memory_id=r.memory_id
        AND m.row_revision=r.expected_revision JOIN memory_retrieval_index i ON i.principal_id=?1
        AND i.source_kind='memory' AND i.source_memory_id=m.id
        UNION ALL
        SELECT i.id FROM recent r JOIN user_preferences p ON p.principal_id=?1 AND p.memory_id=r.memory_id
        AND p.row_revision=r.expected_revision JOIN memory_retrieval_index i ON i.principal_id=?1
        AND i.scope_kind=p.scope_kind AND i.scope_ref=p.scope_ref AND i.source_kind='preference'
        AND i.source_pref_key=p.pref_key")?;
    let rows = stmt.query_map(params![owner, cutoff, now], |r| r.get(0))?;
    rows.collect()
}

fn focus_query(terms: &[String], matched: &[RetrievalRow]) -> Option<String> {
    let mut terms = terms
        .iter()
        .filter(|t| {
            (2..=64).contains(&t.chars().count())
                && t.chars().all(|c| c.is_alphanumeric() || c == '_')
        })
        .take(24)
        .collect::<Vec<_>>();
    terms.sort_by_key(|t| std::cmp::Reverse(t.chars().count()));
    terms.dedup();
    terms.truncate(3);
    if terms.len() < 2
        || matched.iter().any(|row| {
            let lower = row.search_text.to_lowercase();
            terms.iter().all(|term| lower.contains(term.as_str()))
        })
    {
        return None;
    }
    Some(
        terms
            .iter()
            .map(|t| format!("\"{t}\""))
            .collect::<Vec<_>>()
            .join(" AND "),
    )
}

// Both passes use the same owner and namespace predicates. A second pass
// cannot broaden access or drop results from the original query.
pub(super) fn knowledge_matches(
    db: &Connection,
    owner: &str,
    prompt: &str,
    limit: usize,
) -> anyhow::Result<Vec<RetrievalRow>> {
    if !super::fts_table_exists(db)? || !super::sqlite_table_exists(db, "kb_namespaces")? {
        return Ok(Vec::new());
    }
    let query = super::build_fts_query(prompt);
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt=db.prepare("SELECT i.id,i.source_kind,i.memory_kind,i.role,i.search_text,
                i.vector_json,i.embedding_model,i.embedding_dims,i.embedding_version,i.metadata_json,
                i.salience,i.success_state,COALESCE(i.updated_at_ts,i.created_at_ts,0),n.revision
         FROM memory_retrieval_index_fts f
         JOIN memory_retrieval_index i ON i.id=f.rowid
         JOIN kb_namespaces n ON n.owner_user_key=i.user_key
          AND substr(i.source_ref,1,length('kb:'||n.owner_user_key||':'||n.namespace||':')) =
              'kb:'||n.owner_user_key||':'||n.namespace||':'
         WHERE i.source_kind=?1 AND COALESCE(i.user_key,'')=?2
           AND f.memory_retrieval_index_fts MATCH ?3
         ORDER BY f.rank, i.id LIMIT ?4")?;
    let mut run = |q: &str, n: usize| -> rusqlite::Result<Vec<RetrievalRow>> {
        let rows = stmt.query_map(
            params![RETRIEVAL_SOURCE_KB_DOC, owner, q, n as i64],
            super::map_kb_retrieval_row,
        )?;
        rows.collect()
    };
    let mut items = run(&query, limit.clamp(2, 64))?;
    let terms = crate::memory::embedding::tokenize_text(prompt);
    if let Some(q) = focus_query(&terms, &items) {
        let mut ids: HashSet<_> = items.iter().map(|r| r.id).collect();
        for row in run(&q, limit.clamp(1, 8))? {
            if ids.insert(row.id) {
                items.push(row)
            }
        }
    }
    Ok(items)
}

#[cfg(test)]
#[path = "retrieval_refinement_tests.rs"]
mod tests;
