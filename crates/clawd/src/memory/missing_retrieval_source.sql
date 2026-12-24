-- The caller aliases memory_retrieval_index as i and binds the fact prefix to ?1.
-- Both maintenance paths must recognize canonical, numeric and opaque references.
-- Narrow by key before checking exact spelling. CAST alone accepts truncated numbers.
((i.source_kind = 'memory' AND i.source_memory_id IS NOT NULL AND NOT EXISTS (
    SELECT 1 FROM memories m
    WHERE m.id = i.source_memory_id AND m.principal_id = i.principal_id
)) OR (i.source_kind = 'memory_fact' AND NOT EXISTS (
    SELECT 1 FROM memory_facts f
    WHERE f.id = CAST(REPLACE(i.source_ref, ?1, '') AS INTEGER)
      AND f.principal_id = i.principal_id
      AND (i.source_ref = CAST(f.id AS TEXT) OR i.source_ref = ?1 || CAST(f.id AS TEXT))
    UNION ALL
    SELECT 1 FROM memory_facts f
    WHERE f.memory_id = i.source_ref AND f.principal_id = i.principal_id
)))
