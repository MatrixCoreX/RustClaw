WITH ready AS (
    SELECT o.task_id, o.rowid AS position, o.created_at_ts, o.next_attempt_at_ts,
           task.channel,
           coalesce(nullif(trim(task.external_chat_id), ''),
                    nullif(trim(task.external_user_id), ''), CAST(task.chat_id AS TEXT)) AS recipient,
           CASE WHEN task.status='succeeded' AND json_valid(task.result_json)
                THEN coalesce(json_array_length(task.result_json, '$.artifacts'), 0) > 0
                ELSE 0 END AS has_artifacts
    FROM channel_terminal_delivery_outbox o
    LEFT JOIN tasks task ON task.task_id=o.task_id
    WHERE (o.state='pending' AND o.next_attempt_at_ts<=?1)
       OR (o.state='dispatching' AND o.lease_expires_at_ts<=?1)
)
SELECT ready.task_id FROM ready
WHERE ready.has_artifacts=?2
  AND NOT EXISTS (
    SELECT 1
    FROM channel_terminal_delivery_outbox other
    JOIN tasks target ON target.task_id=other.task_id
    WHERE other.state IN ('pending','dispatching')
      AND other.task_id<>ready.task_id
      AND target.channel=ready.channel
      AND coalesce(nullif(trim(target.external_chat_id), ''),
                   nullif(trim(target.external_user_id), ''), CAST(target.chat_id AS TEXT))=ready.recipient
      AND ((other.state='dispatching' AND other.lease_expires_at_ts>?1)
           OR (other.created_at_ts, other.rowid)<(ready.created_at_ts, ready.position))
  )
ORDER BY next_attempt_at_ts, created_at_ts, position
LIMIT 1
