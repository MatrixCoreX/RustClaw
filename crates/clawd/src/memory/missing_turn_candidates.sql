SELECT t.task_id
FROM tasks t
WHERE t.status = 'succeeded' AND t.kind = 'ask'
  AND CASE WHEN json_valid(t.payload_json) THEN
      json_type(t.payload_json)='object'
      AND json_extract(t.payload_json,'$.memory_mode') IS NOT 'isolated'
      AND json_extract(t.payload_json,'$.task_role') IS NOT 'subagent_child'
    ELSE 0 END
  AND NOT EXISTS (SELECT 1 FROM memory_turn_evidence_deferrals d WHERE d.task_id=t.task_id)
  AND NOT EXISTS (
    SELECT 1 FROM memory_jobs j WHERE j.source_task_id = t.task_id
  )
  AND EXISTS (
    SELECT 1 FROM memories m
    WHERE m.principal_id = t.principal_id AND m.chat_id = t.chat_id
      AND m.created_at_ts BETWEEN COALESCE(CAST(t.updated_at AS INTEGER), 0) - 5
                              AND COALESCE(CAST(t.updated_at AS INTEGER), 0) + 5
  )
ORDER BY CAST(t.updated_at AS INTEGER) DESC, t.task_id DESC LIMIT 100;
