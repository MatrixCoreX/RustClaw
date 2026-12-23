# Feishu and Lark

<!-- ai-learning-stage: capabilities-artifacts -->
<!-- ai-learning-audience: operator,developer -->

<!-- ai-learning-navigation:start -->
Previous [RAG knowledge retrieval](17-rag-knowledge-retrieval.md) |
[Architecture index](README.md) |
Next [Remote access](19-remote-access.md)
<!-- ai-learning-navigation:end -->

## Connect the bot

Use the QR setup and bind your account. Test a direct message, then mention the bot in a group topic. Check that the reply returns to that topic. Feishu and Lark have separate app credentials, tenants and feature sets. If chat works but a document is missing, check the tenant, the acting identity, the app scopes and the document's sharing settings.

## Message handling

The connector stores long-connection events in a per-app encrypted queue before acknowledgement. Keep the queue and its key together. It holds up to 512 events of up to 512 KiB each. Failed writes leave the event unacknowledged. Restart recovery uses the platform event ID to deduplicate work. The core handles long-running work and delivery.

Group replies check the app, sender, group and signed target. A mention must address the bot's actual open ID. Configure `bot_open_id` or let the connector request it. Replies can carry attachments. Rich posts, same-group quotes and forwarded text can supply context. Configure `observed_event_types` and restrict business events with `event_tenant_key`. Subscribe and grant access in the tenant too. Event counters start with the connector process.

## Task cards and sign-in

Cards start disabled. Set `task_status_cards` and an authenticated HTTPS `task_workbench_url`. Links contain no access credentials. For actions, enable `task_card_actions` and subscribe to `card.action.trigger`. The connector checks the app, conversation and current owner binding. Owners can inspect or cancel work and handle short one-time approvals in a private chat. Retry applies to unstarted private text tasks. Review longer approvals, digest fields and persistent grants in the console.

Set `FEISHU_WEB_CONSOLE_URL`, `FEISHU_WEB_TENANT_KEY`, `FEISHU_APP_ID` and `FEISHU_APP_SECRET` on the web gateway. Publish `/webd/feishu/start` as the entry point. Register `/webd/feishu/callback` on the same origin. Sign-in requires a unique active binding in that tenant and uses the normal console session.

## Office access and verification

Install and enable the [office skill](../../optional_skills/feishu_office/INTERFACE.md) for the authenticated administrator console. Keep user and app connections separate. Outbound mail, sharing, group changes and writes use task approvals. Each connection must have the relevant scopes and resource access.

| Available operations | Verify in your tenant |
| --- | --- |
| Cards, task actions and workbench login | Publish the app and test login and callback ownership. |
| Docs, wiki, Drive, sheets, tables, uploads and whiteboard nodes | Read a permitted document, write to a test sheet and check duplicate events. |
| Calendars, availability, rooms, tasks, approvals, service desk, automations and project items | Check event subscriptions and approval boundaries. |
| Recordings, minutes, follow-up drafts, mail, contacts and groups | Check the acting user and revoke access in a test tenant. |
| Department, HR, attendance, OKR, app and audit queries | Check product entitlement and tenant isolation. Only explicitly granted writes such as a scoped department rename are available. |

## Meeting follow-ups

Subscribe to `minutes.minute.generated_v1` and grant transcript, subscription and identity access. Recording readiness alone does not provide a minutes ID. Set `event_tenant_key`. Replace the empty `meeting_followups` array with one `[[feishu.meeting_followups]]` entry per meeting containing `meeting_id`, the bound administrator's `owner_open_id` and the user `connection`. Grant `preview_minutes_followups` to the connection with matching `app_id`, `tenant_key` and `actor_open_id`. Restart the connector.

The event handler checks the app, tenant, meeting, subscriber and event lease. It queues one private task per minutes record with up to 12 explicitly marked source passages. Request subscription changes and task creation separately in the console.
