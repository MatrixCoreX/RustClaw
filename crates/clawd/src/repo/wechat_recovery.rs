//! An explicit refusal is final for automatic delivery. The owner may ask
//! for a new attempt after a new inbound turn on the same account and peer.
use super::*;

fn rejected(part: &Part) -> bool {
    part.receipt.as_ref().is_some_and(|r| {
        r.channel == claw_core::types::ChannelKind::Wechat
            && r.adapter == "wechat_ilink"
            && r.status == ChannelDeliveryStatus::Failed
            && r.error_code.as_deref() == Some("channel.provider.not_accepted")
            && r.provider_error_code.as_deref() == Some("-2")
            && !r.retryable
            && r.provider_message_ids.is_empty()
            && r.parts.iter().all(|p| {
                p.status == ChannelDeliveryStatus::Failed && p.provider_message_id.is_none()
            })
    })
}

pub(super) fn refresh(
    db: &Connection,
    id: &str,
    snapshot: &Snapshot,
) -> anyhow::Result<Option<bool>> {
    if !rejected(&snapshot.parent)
        || !snapshot.parts.iter().all(rejected)
        || !scheduled_outbox_owned(db, id)?
    {
        return Ok(None);
    }
    let Some(r) = snapshot.parent.receipt.as_ref() else {
        return Ok(None);
    };
    // Never cross a rebind. For legacy schedules without an account, anchor
    // to the most recent inbound account at the time of the rejection.
    let changed:bool = db.query_row(
        "WITH inbound AS (
            SELECT i.rowid AS seq, CAST(i.created_at AS INTEGER) AS ts,
                   trim(json_extract(i.payload_json,'$.channel_ingress.account_id')) AS account,
                   trim(json_extract(i.payload_json,'$.channel_ingress.context_token')) AS ctx,
                   trim(json_extract(t.payload_json,'$.channel_ingress.account_id')) AS pinned
              FROM tasks t JOIN tasks i ON i.channel=t.channel
               AND i.external_user_id=t.external_user_id
               AND i.principal_id=t.principal_id AND i.user_key=t.user_key
             WHERE t.task_id=?1 AND t.channel='wechat' AND i.kind='ask'
               AND CASE WHEN json_valid(i.payload_json) AND json_valid(t.payload_json) THEN
                   json_extract(t.payload_json,'$.schedule_triggered')=1
               AND json_extract(i.payload_json,'$.schedule_triggered') IS NOT 1
               AND json_extract(i.payload_json,'$.channel_ingress.reply_target.external_id')=t.external_user_id
               AND coalesce(json_extract(t.payload_json,'$.channel_ingress.reply_target.external_id'),t.external_user_id)=t.external_user_id
               ELSE 0 END
        ), prior AS (SELECT * FROM inbound WHERE ts<=?2 ORDER BY ts DESC, seq DESC LIMIT 1),
           fresh AS (SELECT * FROM inbound WHERE ts>?2 ORDER BY ts DESC, seq DESC LIMIT 1)
        SELECT EXISTS(SELECT 1 FROM fresh f, prior p WHERE f.account=p.account
           AND f.account<>'' AND (p.pinned IS NULL OR p.pinned=f.account)
           AND p.ctx<>'' AND f.ctx<>'' AND f.ctx<>p.ctx)",
        params![id,r.updated_at_ts],|row|row.get(0))?;
    Ok(Some(changed))
}
