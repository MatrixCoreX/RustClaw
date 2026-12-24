UPDATE memory_evidence SET availability = 'source_unavailable', redacted_excerpt = NULL
WHERE availability = 'available' AND source_type = 'memory'
  AND NOT EXISTS (
    SELECT 1 FROM memories m
    WHERE m.id = CAST(memory_evidence.source_ref AS INTEGER)
      AND CAST(m.id AS TEXT) = memory_evidence.source_ref
      AND m.principal_id = memory_evidence.principal_id
  )
