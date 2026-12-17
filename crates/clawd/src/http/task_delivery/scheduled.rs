use super::*;
use rusqlite::OptionalExtension;

pub(super) struct ScheduledTarget {
    pub job_id: String,
    pub outbox_owned: bool,
}

pub(super) fn registered_run(
    state: &AppState,
    task_id: &str,
) -> anyhow::Result<Option<ScheduledTarget>> {
    let db = state.core.db.get()?;
    db.query_row(
        "SELECT job_id, coalesce(json_extract(result_json,'$.notification.delivery_owner')
                = 'terminal_outbox', 0)
         FROM scheduled_job_runs WHERE task_id=?1 ORDER BY id DESC LIMIT 1",
        [task_id],
        |row| {
            Ok(ScheduledTarget {
                job_id: row.get(0)?,
                outbox_owned: row.get(1)?,
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

pub(super) async fn deliver(
    state: &AppState,
    record: &TaskDeliveryRecord,
    payload: &Value,
    run: ScheduledTarget,
    status: TaskStatus,
) -> anyhow::Result<ChannelTaskDeliveryResponse> {
    if !run.outbox_owned || payload["schedule_preview"] == true {
        anyhow::bail!("channel_delivery_schedule_not_queued");
    }
    let success = matches!(status, TaskStatus::Succeeded);
    let enabled = if success {
        "schedule_notify_success"
    } else {
        "schedule_notify_failure"
    };
    if payload[enabled] == false {
        anyhow::bail!("channel_delivery_schedule_not_queued");
    }
    let owner = record.owner_principal_id.as_deref();
    let key = record
        .task
        .user_key
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("channel_delivery_owner_missing"))?;
    let identity = crate::repo::auth::resolve_auth_identity_by_key(state, key)?
        .filter(|identity| owner.is_none_or(|owner| identity.principal_id == owner))
        .ok_or_else(|| anyhow::anyhow!("channel_delivery_authorization_revoked"))?;

    // New jobs carrying a channel ingress remain tied to its current binding.
    // Legacy schedules use the enabled principal of the registered job's task.
    if payload
        .get("channel_ingress")
        .is_some_and(|value| !value.is_null())
    {
        let bound = current_delivery_identity(state, record, payload)
            .map_err(|code| anyhow::anyhow!(code))?;
        if bound.principal_id != identity.principal_id {
            anyhow::bail!("channel_delivery_scope_mismatch");
        }
    }

    if waiting_for_task_artifact_materialization(record, &status) {
        return Ok(pending_artifact_materialization_response());
    }
    let (text, _, artifacts) = terminal_delivery_content(state, record, payload, status);
    let prefix = if success {
        crate::i18n_t_with_default(
            state,
            "clawd.msg.schedule_run_success_prefix",
            "Scheduled job executed successfully",
        )
    } else {
        crate::i18n_t_with_default(
            state,
            "clawd.msg.schedule_run_failed_prefix",
            "Scheduled job execution failed",
        )
    };
    let label = crate::i18n_t_with_default(state, "clawd.msg.schedule_run_job_id_label", "Job ID");
    let message = format!("{text}\n\n{prefix}\n{label}: {}", run.job_id);
    let envelope = crate::delivery_service::build_scheduled_delivery_envelope(
        state,
        &record.task,
        payload,
        message.trim(),
    )?;
    crate::delivery_service::deliver_task_envelope_with_artifacts(
        state,
        &record.task,
        payload,
        &envelope,
        artifacts.as_deref(),
    )
    .await
    .map(crate::delivery_service::ChannelDeliveryServiceResult::into_task_response)
}
