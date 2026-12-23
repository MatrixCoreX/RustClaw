-- Merge two disjoint ownership ranges in index order. Do not sort journals
-- or scan other principals to locate a page of this owner's conversations.
WITH candidates AS NOT MATERIALIZED (
    SELECT tasks.principal_id, tasks.user_key, tasks.user_id, tasks.task_id,
           CAST(COALESCE(NULLIF(tasks.created_at, ''), '0') AS INTEGER) AS created_ts,
           json_extract(tasks.payload_json, '$.conversation_id') AS conversation_id
    FROM tasks
    WHERE tasks.kind = 'ask'
      AND CASE WHEN json_valid(tasks.payload_json)
               THEN json_type(tasks.payload_json, '$.conversation_id') = 'text'
               ELSE 0 END
      AND NOT EXISTS (
           SELECT 1
           FROM conversation_archives
           WHERE (
                   owner_principal_id = ?1
                   OR (owner_principal_id IS NULL AND owner_user_key = ?2)
                 )
             AND conversation_id = json_extract(tasks.payload_json, '$.conversation_id')
      )
      AND CAST(COALESCE(NULLIF(tasks.created_at, ''), '0') AS INTEGER) <= COALESCE(?4, 9223372036854775807)
      AND (?4 IS NULL OR CAST(COALESCE(NULLIF(tasks.created_at, ''), '0') AS INTEGER) < ?4
           OR tasks.task_id < ?5)
)
SELECT task_id, created_ts, conversation_id FROM candidates WHERE principal_id = ?1
UNION ALL
SELECT task_id, created_ts, conversation_id FROM candidates
WHERE principal_id IS NULL AND (user_key = ?2 OR (user_key IS NULL AND user_id = ?3))
ORDER BY created_ts DESC, task_id DESC;
