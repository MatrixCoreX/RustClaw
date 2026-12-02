#[derive(Default, Deserialize)]
struct FeishuMeetingAutomation {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    event_tenant_key: String,
    #[serde(default)]
    meeting_followups: Vec<claw_core::feishu_meeting_followups::MeetingFollowupRule>,
}

async fn submit_feishu_meeting_followup(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> StatusCode {
    use claw_core::feishu_meeting_followups::{MinutesGenerated, FOLLOWUP_LEASE_HEADER};
    use claw_core::types::{ChannelKind, SubmitTaskRequest, TaskKind};

    if !has_channel_access(&state, &headers) {
        return StatusCode::FORBIDDEN;
    }
    let Some(lease_token) = headers
        .get(FOLLOWUP_LEASE_HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|value| uuid::Uuid::parse_str(value).is_ok())
    else {
        return StatusCode::FORBIDDEN;
    };
    let Ok(event) = serde_json::from_slice::<MinutesGenerated>(&body) else {
        return StatusCode::BAD_REQUEST;
    };
    let Some(app) = state.channels.feishu_send_config.as_ref() else {
        return StatusCode::NO_CONTENT;
    };
    let settings: FeishuMeetingAutomation =
        match read_feishu_config_value(&state).and_then(|config| match config.get("feishu") {
            Some(section) => section.clone().try_into().map_err(Into::into),
            None => Ok(FeishuMeetingAutomation::default()),
        }) {
            Ok(settings) => settings,
            Err(_) => return StatusCode::SERVICE_UNAVAILABLE,
        };
    let Some(rule) = event
        .eligible_rule(
            &app.app_id,
            &settings.event_tenant_key,
            &settings.meeting_followups,
        )
        .filter(|_| settings.enabled)
    else {
        return StatusCode::NO_CONTENT;
    };
    match crate::repo::channel_event_admission::has_active_feishu_event_lease(
        &state.core.db,
        &app.app_id,
        &event.header.event_id,
        &body,
        lease_token,
    ) {
        Ok(true) => {}
        Ok(false) => return StatusCode::CONFLICT,
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE,
    }
    let identity =
        match crate::repo::auth::resolve_unique_feishu_web_identity(&state, &rule.owner_open_id) {
            Ok(Some(identity)) if identity.role.eq_ignore_ascii_case("admin") => identity,
            Ok(_) => return StatusCode::NO_CONTENT,
            Err(_) => return StatusCode::SERVICE_UNAVAILABLE,
        };
    let idempotency_key = event.idempotency_key(rule);
    // Feishu may deliver the same Minutes with a new event ID. Acknowledge
    // existing work before the ordinary per-user task limit is charged.
    match crate::repo::submit::find_task_by_idempotency_key(
        &state,
        Some(&idempotency_key),
        identity.user_id,
        ChannelKind::Ui,
    ) {
        Ok(Some(_)) => return StatusCode::NO_CONTENT,
        Ok(None) => {}
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE,
    }
    let capability = "feishu.preview_minutes_followups";
    let Some(crate::AgentAction::CallSkill { skill, args }) =
        crate::capability_resolver::resolve_capability_action_for_state(
            &state,
            capability,
            json!({
                "connection": rule.connection,
                "resource": {"minute_token": event.event.minute_token},
                "data": {
                    "tenant_key": event.header.tenant_key,
                    "owner_open_id": rule.owner_open_id,
                    "app_id": app.app_id,
                }
            }),
        )
    else {
        return StatusCode::SERVICE_UNAVAILABLE;
    };
    let request = SubmitTaskRequest {
        user_id: Some(identity.user_id),
        chat_id: Some(identity.chat_id),
        user_key: Some(identity.user_key),
        channel: Some(ChannelKind::Ui),
        external_user_id: None,
        external_chat_id: None,
        ingress: None,
        idempotency_key: Some(idempotency_key),
        kind: TaskKind::RunSkill,
        payload: json!({
            "skill_name": skill,
            "args": args,
        }),
    };
    let mut policy = HeaderMap::new();
    policy.insert(
        crate::task_execution_policy::EXECUTION_MODE_HEADER,
        axum::http::HeaderValue::from_static("ask"),
    );
    let (status, Json(result)) = crate::submit_task(State(state), policy, Json(request)).await;
    if status.is_success() && result.ok && result.data.is_some() {
        StatusCode::NO_CONTENT
    } else if status == StatusCode::TOO_MANY_REQUESTS {
        status
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}

#[cfg(test)]
#[path = "feishu_meeting_followups_tests.rs"]
mod feishu_meeting_followups_tests;
