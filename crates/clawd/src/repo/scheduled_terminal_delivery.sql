-- The registered run owns delivery. Only the staged notification may use the outbox.
DROP TRIGGER IF EXISTS scheduled_run_owns_terminal_delivery;
CREATE TRIGGER scheduled_run_owns_terminal_delivery
BEFORE INSERT ON channel_terminal_delivery_outbox
WHEN EXISTS (
    SELECT 1 FROM scheduled_job_runs
    WHERE task_id=NEW.task_id
      AND (json_extract(result_json,'$.notification.delivery_owner') IS NOT 'terminal_outbox'
           OR json_extract(result_json,'$.notification.delivery_status') IS NOT 'pending'
           OR (SELECT status IN ('succeeded','failed','timeout')
               FROM tasks WHERE task_id=NEW.task_id) IS NOT 1
           OR json_extract(result_json,'$.task_success') IS NOT
                  (SELECT status='succeeded' FROM tasks WHERE task_id=NEW.task_id))
)
BEGIN
    SELECT RAISE(IGNORE);
END;

-- Legacy scheduled jobs may lack the ingress envelope required by the generic trigger.
CREATE TRIGGER IF NOT EXISTS scheduled_delivery_on_terminal_task
AFTER UPDATE OF status,result_json ON tasks
WHEN NEW.status IN ('succeeded','failed','timeout')
 AND (OLD.status NOT IN ('succeeded','failed','canceled','timeout')
      OR (NEW.status='succeeded' AND NEW.result_json IS NOT OLD.result_json))
 AND NEW.channel != 'ui'
 AND length(trim(NEW.user_key)) > 0
 AND EXISTS (
    SELECT 1 FROM scheduled_job_runs
    WHERE task_id=NEW.task_id
      AND json_extract(result_json,'$.notification.delivery_owner')='terminal_outbox'
      AND json_extract(result_json,'$.notification.delivery_status')='pending'
      AND json_extract(result_json,'$.task_success')=(NEW.status='succeeded')
 )
BEGIN
    INSERT OR IGNORE INTO channel_terminal_delivery_outbox(
        task_id,state,next_attempt_at_ts,created_at_ts,updated_at_ts
    ) VALUES(NEW.task_id,'pending',0,unixepoch(),unixepoch());
END;

-- Receipt triggers own transport outcomes. Record local rejections and exhausted retries
-- which may have no provider receipt, without overriding an accepted/settled receipt.
CREATE TRIGGER IF NOT EXISTS scheduled_delivery_on_outbox_failure
AFTER UPDATE OF state ON channel_terminal_delivery_outbox
WHEN NEW.state='failed'
BEGIN
    UPDATE scheduled_job_runs
    SET result_json=json_set(result_json,
        '$.notification.delivery_status',
          CASE WHEN NEW.last_error_code='channel_delivery_confirmation_required'
               THEN 'query_required' ELSE 'failed' END,
        '$.notification.error_code',coalesce(NEW.last_error_code,'channel_send_failed'),
        '$.notification.retryable',json('false'))
    WHERE task_id=NEW.task_id
      AND json_extract(result_json,'$.notification.delivery_owner')='terminal_outbox'
      AND json_extract(result_json,'$.notification.delivery_status')='pending';
END;
