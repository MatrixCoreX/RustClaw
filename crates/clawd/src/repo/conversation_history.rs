use std::collections::{HashMap, HashSet};

use claw_core::{conversation_input::ConversationInputContent, types::AuthIdentity};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{task_artifacts::TaskArtifactManifest, AppState};

const DEFAULT_PAGE_LIMIT: usize = 120;
const MAX_PAGE_LIMIT: usize = 200;
const MAX_USER_TEXT_BYTES: usize = 16 * 1024;
const MAX_ASSISTANT_TEXT_BYTES: usize = 64 * 1024;
const MAX_ERROR_TEXT_BYTES: usize = 8 * 1024;
const DEFAULT_BODY_RANGE_BYTES: usize = 64 * 1024;
const MAX_BODY_RANGE_BYTES: usize = 256 * 1024;
const MAX_CONVERSATION_TITLE_CHARS: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConversationBodyField {
    User,
    Assistant,
    Error,
}

impl ConversationBodyField {
    pub(crate) fn parse(value: &str) -> anyhow::Result<Self> {
        match value.trim() {
            "user" => Ok(Self::User),
            "assistant" => Ok(Self::Assistant),
            "error" => Ok(Self::Error),
            _ => anyhow::bail!("conversation_body_field_invalid"),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ConversationBodyContinuation {
    pub(crate) kind: String,
    pub(crate) url: String,
    pub(crate) next_start_byte: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ConversationBodyDescriptor {
    pub(crate) schema_version: u32,
    pub(crate) complete: bool,
    pub(crate) original_size_bytes: usize,
    pub(crate) returned_size_bytes: usize,
    pub(crate) content_sha256: String,
    pub(crate) continuation: Option<ConversationBodyContinuation>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ConversationBodyPage {
    pub(crate) schema_version: u32,
    pub(crate) status: String,
    pub(crate) task_id: String,
    pub(crate) field: String,
    pub(crate) text: String,
    pub(crate) start_byte: usize,
    pub(crate) end_byte: usize,
    pub(crate) total_size_bytes: usize,
    pub(crate) complete: bool,
    pub(crate) next_start_byte: Option<usize>,
    pub(crate) content_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ConversationHistoryTurn {
    pub(crate) schema_version: u32,
    pub(crate) conversation_id: String,
    pub(crate) agent_id: Option<String>,
    pub(crate) external_chat_id: Option<String>,
    pub(crate) conversation_title: Option<String>,
    #[serde(default)]
    pub(crate) conversation_inputs: Vec<ConversationHistoryInput>,
    #[serde(default)]
    pub(crate) conversation_replies: Vec<ConversationHistoryReply>,
    pub(crate) task_id: String,
    pub(crate) status: String,
    pub(crate) user_text: Option<String>,
    pub(crate) assistant_text: Option<String>,
    pub(crate) error_text: Option<String>,
    pub(crate) user_text_result: Option<ConversationBodyDescriptor>,
    pub(crate) assistant_text_result: Option<ConversationBodyDescriptor>,
    pub(crate) error_text_result: Option<ConversationBodyDescriptor>,
    pub(crate) attachment_count: usize,
    pub(crate) attachment_kinds: Vec<String>,
    pub(crate) artifacts: Vec<TaskArtifactManifest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) artifact_delivery: Option<Value>,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ConversationHistoryInput {
    pub(crate) schema_version: u32,
    pub(crate) input_id: String,
    pub(crate) client_message_id: String,
    pub(crate) input_seq: u64,
    pub(crate) text: String,
    pub(crate) disposition: String,
    pub(crate) decision_ref: Option<String>,
    pub(crate) instruction_revision: u64,
    pub(crate) accepted_at: i64,
    pub(crate) updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ConversationHistoryReply {
    pub(crate) schema_version: u32,
    pub(crate) reply_id: String,
    pub(crate) input_id: Option<String>,
    pub(crate) relation: String,
    pub(crate) lifecycle_stage: String,
    pub(crate) text: String,
    pub(crate) instruction_revision: u64,
    pub(crate) execution_epoch: u64,
    pub(crate) created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ConversationHistoryPage {
    pub(crate) schema_version: u32,
    pub(crate) status: String,
    pub(crate) turns: Vec<ConversationHistoryTurn>,
    pub(crate) next_cursor: Option<String>,
    pub(crate) truncated: bool,
    pub(crate) content_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ConversationTitleUpdate {
    pub(crate) schema_version: u32,
    pub(crate) status: String,
    pub(crate) conversation_id: String,
    pub(crate) title: String,
    pub(crate) updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ConversationArchiveUpdate {
    pub(crate) schema_version: u32,
    pub(crate) status: String,
    pub(crate) conversation_id: String,
    pub(crate) archived_at: i64,
}

pub(crate) fn list_conversation_history(
    state: &AppState,
    identity: &AuthIdentity,
    limit: Option<usize>,
    cursor: Option<&str>,
) -> anyhow::Result<ConversationHistoryPage> {
    let limit = limit.unwrap_or(DEFAULT_PAGE_LIMIT).clamp(1, MAX_PAGE_LIMIT);
    let cursor = cursor.map(parse_cursor).transpose()?;
    let mut db = state
        .core
        .db
        .get()
        .map_err(|error| anyhow::anyhow!("conversation_history_db_pool_failed:{error}"))?;
    // Keep ownership, archive visibility and follow-ups in the same read snapshot.
    let tx = db.transaction()?;
    let mut keys = page_keys(&tx, identity, cursor.as_ref(), limit)?;
    let truncated = keys.len() > limit;
    keys.truncate(limit);
    let next_cursor = if truncated {
        keys.last()
            .map(|key| format!("{}:{}", key.created_at, key.task_id))
    } else {
        None
    };
    let mut turns = Vec::with_capacity(keys.len());
    if !keys.is_empty() {
        let page = serde_json::to_string(&keys.iter().map(|k| &k.task_id).collect::<Vec<_>>())?;
        let mut inputs = load_page_inputs(&tx, identity, &page)?;
        let mut replies = load_page_replies(&tx, identity, &page)?;
        let mut by_task = HashMap::with_capacity(keys.len());
        let mut stmt = tx.prepare_cached(
            "SELECT tasks.task_id, tasks.external_chat_id, tasks.payload_json, tasks.status,
                tasks.result_json, tasks.error_text,
                CAST(COALESCE(NULLIF(tasks.created_at, ''), '0') AS INTEGER),
                CAST(COALESCE(NULLIF(tasks.updated_at, ''), tasks.created_at, '0') AS INTEGER),
                (
                    SELECT title
                    FROM conversation_metadata
                    WHERE conversation_id =
                            json_extract(tasks.payload_json, '$.conversation_id')
                      AND (
                            owner_principal_id = ?1
                            OR (
                                owner_principal_id IS NULL
                                AND owner_user_key = ?2
                            )
                      )
                    ORDER BY CAST(COALESCE(NULLIF(updated_at, ''), '0') AS INTEGER) DESC
                    LIMIT 1
                )
             FROM tasks WHERE task_id IN (SELECT value FROM json_each(?3))",
        )?;
        let rows = stmt.query_map(
            params![identity.principal_id, identity.user_key, page],
            |row| {
                Ok(HistoryRow {
                    task_id: row.get(0)?,
                    external_chat_id: row.get(1)?,
                    payload_json: row.get(2)?,
                    status: row.get(3)?,
                    result_json: row.get(4)?,
                    error_text: row.get(5)?,
                    created_at: row.get(6)?,
                    updated_at: row.get(7)?,
                    conversation_title: row.get(8)?,
                })
            },
        )?;
        // Project one result at a time. Never retain a page of execution journals.
        for row in rows {
            let row = row?;
            let followups = inputs.remove(&row.task_id).unwrap_or_default();
            let side_replies = replies.remove(&row.task_id).unwrap_or_default();
            if let Some(turn) = project_turn(row, followups, side_replies) {
                by_task.insert(turn.task_id.clone(), turn);
            }
        }
        turns.extend(
            keys.into_iter()
                .filter_map(|key| by_task.remove(&key.task_id)),
        );
    }
    tx.commit()?;
    drop(db);
    let content_sha256 = format!("{:x}", Sha256::digest(serde_json::to_vec(&turns)?));
    Ok(ConversationHistoryPage {
        schema_version: 1,
        status: "ok".to_string(),
        turns,
        next_cursor,
        truncated,
        content_sha256,
    })
}

// Select only small keys before fetching any result JSON. Stop after one
// *visible* lookahead so invalid identifiers never exhaust a page or its cursor.
fn page_keys(
    db: &rusqlite::Connection,
    identity: &AuthIdentity,
    cursor: Option<&HistoryCursor>,
    limit: usize,
) -> rusqlite::Result<Vec<HistoryCursor>> {
    let mut stmt = db.prepare_cached(include_str!("conversation_history_keys.sql"))?;
    let mut rows = stmt.query(params![
        identity.principal_id,
        identity.user_key,
        identity.user_id,
        cursor.map(|key| key.created_at),
        cursor.map(|key| key.task_id.as_str()),
    ])?;
    let mut keys = Vec::with_capacity(limit + 1);
    while let Some(row) = rows.next()? {
        if bounded_machine_ref(&row.get::<_, String>(2)?).is_none() {
            continue;
        }
        keys.push(HistoryCursor {
            task_id: row.get(0)?,
            created_at: row.get(1)?,
        });
        if keys.len() > limit {
            break;
        }
    }
    Ok(keys)
}

pub(crate) fn read_conversation_body_range(
    state: &AppState,
    identity: &AuthIdentity,
    task_id: &str,
    field: ConversationBodyField,
    start_byte: Option<usize>,
    limit_bytes: Option<usize>,
    expected_sha256: Option<&str>,
) -> anyhow::Result<ConversationBodyPage> {
    let task_id = uuid::Uuid::parse_str(task_id.trim())
        .map_err(|_| anyhow::anyhow!("conversation_body_task_id_invalid"))?
        .to_string();
    let db = state
        .core
        .db
        .get()
        .map_err(|error| anyhow::anyhow!("conversation_body_db_pool_failed:{error}"))?;
    let row = db.query_row(
        "SELECT payload_json, result_json, error_text
         FROM tasks
         WHERE task_id = ?1
           AND kind = 'ask'
           AND (
                principal_id = ?2
                OR (
                    principal_id IS NULL
                    AND (user_key = ?3 OR (user_key IS NULL AND user_id = ?4))
                )
           )",
        params![
            task_id,
            identity.principal_id,
            identity.user_key,
            identity.user_id
        ],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        },
    );
    let (payload_json, result_json, error_text) = match row {
        Ok(row) => row,
        Err(rusqlite::Error::QueryReturnedNoRows) => {
            anyhow::bail!("conversation_body_not_found")
        }
        Err(error) => return Err(error.into()),
    };
    let payload = serde_json::from_str::<Value>(&payload_json)?;
    let result = result_json.as_deref().and_then(history_result);
    let body = match field {
        ConversationBodyField::User => payload.get("text").and_then(Value::as_str),
        ConversationBodyField::Assistant => result.as_ref().and_then(visible_result_text),
        ConversationBodyField::Error => error_text.as_deref(),
    }
    .map(str::trim)
    .filter(|text| !text.is_empty())
    .ok_or_else(|| anyhow::anyhow!("conversation_body_not_found"))?;
    let content_sha256 = format!("{:x}", Sha256::digest(body.as_bytes()));
    if let Some(expected) = expected_sha256
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if !valid_sha256(expected) {
            anyhow::bail!("conversation_body_sha256_invalid");
        }
        if !expected.eq_ignore_ascii_case(&content_sha256) {
            anyhow::bail!("conversation_body_stale_snapshot");
        }
    }
    let start_byte = start_byte.unwrap_or(0);
    if start_byte > body.len() || !body.is_char_boundary(start_byte) {
        anyhow::bail!("conversation_body_range_invalid");
    }
    let limit_bytes = limit_bytes
        .unwrap_or(DEFAULT_BODY_RANGE_BYTES)
        .clamp(1, MAX_BODY_RANGE_BYTES);
    let end_byte = range_end(body, start_byte, limit_bytes);
    let complete = end_byte == body.len();
    Ok(ConversationBodyPage {
        schema_version: 1,
        status: "ok".to_string(),
        task_id,
        field: field.as_str().to_string(),
        text: body[start_byte..end_byte].to_string(),
        start_byte,
        end_byte,
        total_size_bytes: body.len(),
        complete,
        next_start_byte: (!complete).then_some(end_byte),
        content_sha256,
    })
}

pub(crate) fn archive_conversation(
    state: &AppState,
    identity: &AuthIdentity,
    conversation_id: &str,
) -> anyhow::Result<ConversationArchiveUpdate> {
    let conversation_id = bounded_machine_ref(conversation_id)
        .ok_or_else(|| anyhow::anyhow!("conversation_id_invalid"))?;
    let db = state
        .core
        .db
        .get()
        .map_err(|error| anyhow::anyhow!("conversation_archive_db_pool_failed:{error}"))?;
    let visible = db.query_row(
        "SELECT EXISTS(
            SELECT 1
            FROM tasks
            WHERE kind = 'ask'
              AND json_valid(payload_json)
              AND json_extract(payload_json, '$.conversation_id') = ?1
              AND (
                    principal_id = ?2
                    OR (
                        principal_id IS NULL
                        AND (user_key = ?3 OR (user_key IS NULL AND user_id = ?4))
                    )
              )
         )",
        params![
            conversation_id,
            identity.principal_id,
            identity.user_key,
            identity.user_id,
        ],
        |row| row.get::<_, i64>(0),
    )? != 0;
    if !visible {
        anyhow::bail!("conversation_not_found");
    }
    let archived_at = crate::app_helpers::now_ts_u64() as i64;
    db.execute(
        "INSERT INTO conversation_archives (
            owner_user_key, owner_user_id, owner_principal_id, conversation_id, archived_at
         ) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(owner_principal_id, conversation_id) WHERE owner_principal_id IS NOT NULL
         DO UPDATE SET
            owner_user_key = excluded.owner_user_key,
            owner_user_id = excluded.owner_user_id,
            archived_at = excluded.archived_at",
        params![
            identity.user_key,
            identity.user_id,
            identity.principal_id,
            conversation_id,
            archived_at.to_string(),
        ],
    )?;
    Ok(ConversationArchiveUpdate {
        schema_version: 1,
        status: "ok".to_string(),
        conversation_id,
        archived_at,
    })
}

pub(crate) fn update_conversation_title(
    state: &AppState,
    identity: &AuthIdentity,
    conversation_id: &str,
    title: &str,
) -> anyhow::Result<ConversationTitleUpdate> {
    let conversation_id = bounded_machine_ref(conversation_id)
        .ok_or_else(|| anyhow::anyhow!("conversation_id_invalid"))?;
    let title = normalized_conversation_title(title)
        .ok_or_else(|| anyhow::anyhow!("conversation_title_invalid"))?;
    let updated_at = crate::app_helpers::now_ts_u64() as i64;
    let now = updated_at.to_string();
    let db = state
        .core
        .db
        .get()
        .map_err(|error| anyhow::anyhow!("conversation_title_db_pool_failed:{error}"))?;
    if !conversation_exists_for_owner(&db, identity, &conversation_id)? {
        anyhow::bail!("conversation_not_found");
    }
    db.execute(
        "INSERT INTO conversation_metadata (
            owner_user_key, owner_user_id, owner_principal_id, conversation_id, title, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
         ON CONFLICT(owner_principal_id, conversation_id) WHERE owner_principal_id IS NOT NULL
         DO UPDATE SET
            owner_user_key = excluded.owner_user_key,
            owner_user_id = excluded.owner_user_id,
            title = excluded.title,
            updated_at = excluded.updated_at",
        params![
            identity.user_key,
            identity.user_id,
            identity.principal_id,
            conversation_id,
            title,
            now,
        ],
    )?;
    Ok(ConversationTitleUpdate {
        schema_version: 1,
        status: "ok".to_string(),
        conversation_id,
        title,
        updated_at,
    })
}

fn conversation_exists_for_owner(
    db: &rusqlite::Connection,
    identity: &AuthIdentity,
    conversation_id: &str,
) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(
            SELECT 1
            FROM tasks
            WHERE kind = 'ask'
              AND json_valid(payload_json)
              AND json_extract(payload_json, '$.conversation_id') = ?1
              AND (
                    principal_id = ?2
                    OR (
                        principal_id IS NULL
                        AND (user_key = ?3 OR (user_key IS NULL AND user_id = ?4))
                    )
              )
         )",
        params![
            conversation_id,
            identity.principal_id,
            identity.user_key,
            identity.user_id
        ],
        |row| row.get::<_, i64>(0),
    )
    .map(|value| value != 0)
}

#[derive(Debug)]
struct HistoryRow {
    task_id: String,
    external_chat_id: Option<String>,
    payload_json: String,
    status: String,
    result_json: Option<String>,
    error_text: Option<String>,
    created_at: i64,
    updated_at: i64,
    conversation_title: Option<String>,
}

fn project_turn(
    row: HistoryRow,
    conversation_inputs: Vec<ConversationHistoryInput>,
    conversation_replies: Vec<ConversationHistoryReply>,
) -> Option<ConversationHistoryTurn> {
    let payload = serde_json::from_str::<Value>(&row.payload_json).ok()?;
    let conversation_id = bounded_machine_ref(payload.get("conversation_id")?.as_str()?)?;
    let user_body = payload
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let user_text = user_body.map(|text| bounded_text(text, MAX_USER_TEXT_BYTES));
    let user_text_result = user_body.map(|text| {
        body_descriptor(
            &row.task_id,
            ConversationBodyField::User,
            text,
            MAX_USER_TEXT_BYTES,
        )
    });
    let (attachment_count, attachment_kinds) = attachment_projection(&payload);
    let result = row.result_json.as_deref().and_then(history_result);
    let assistant_body = result.as_ref().and_then(visible_result_text);
    let assistant_text = assistant_body.map(|text| bounded_text(text, MAX_ASSISTANT_TEXT_BYTES));
    let assistant_text_result = assistant_body.map(|text| {
        body_descriptor(
            &row.task_id,
            ConversationBodyField::Assistant,
            text,
            MAX_ASSISTANT_TEXT_BYTES,
        )
    });
    let artifacts = crate::task_artifacts::manifests_from_result(result.as_ref());
    let artifact_delivery = result
        .as_ref()
        .and_then(|value| value.get("artifact_delivery"))
        .filter(|summary| summary.get("schema_version").and_then(Value::as_u64) == Some(1))
        .and_then(|summary| {
            Some(serde_json::json!({
                "schema_version": 1,
                "candidate_count": summary.get("candidate_count")?.as_u64()?,
                "delivered_count": summary.get("delivered_count")?.as_u64()?,
                "truncated": summary.get("truncated")?.as_bool()?,
                "max_items": summary.get("max_items")?.as_u64()?,
            }))
        });
    let error_body = row
        .error_text
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let error_text = error_body.map(|text| bounded_text(text, MAX_ERROR_TEXT_BYTES));
    let error_text_result = error_body.map(|text| {
        body_descriptor(
            &row.task_id,
            ConversationBodyField::Error,
            text,
            MAX_ERROR_TEXT_BYTES,
        )
    });
    Some(ConversationHistoryTurn {
        schema_version: 1,
        conversation_id,
        agent_id: payload
            .get("agent_id")
            .and_then(Value::as_str)
            .and_then(bounded_machine_ref),
        external_chat_id: row
            .external_chat_id
            .map(|value| bounded_text(value.trim(), 256))
            .filter(|value| !value.is_empty()),
        conversation_title: row
            .conversation_title
            .as_deref()
            .and_then(normalized_conversation_title),
        conversation_inputs,
        conversation_replies,
        task_id: row.task_id,
        status: row.status,
        user_text,
        assistant_text,
        error_text,
        user_text_result,
        assistant_text_result,
        error_text_result,
        attachment_count,
        attachment_kinds,
        artifacts,
        artifact_delivery,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

fn load_page_replies(
    db: &rusqlite::Connection,
    identity: &AuthIdentity,
    page: &str,
) -> anyhow::Result<HashMap<String, Vec<ConversationHistoryReply>>> {
    let mut statement = db.prepare_cached(
        "SELECT reply_id, input_id, relation, lifecycle_stage, text,
                instruction_revision, execution_epoch, created_at_ts, task_id
         FROM conversation_reply_items
         WHERE task_id IN (SELECT value FROM json_each(?1)) AND owner_principal_id = ?2
           AND relation IN ('side_reply', 'clarification')
           AND LENGTH(TRIM(text)) > 0
         ORDER BY task_id, created_at_ts ASC, reply_id ASC",
    )?;
    let rows = statement.query_map(params![page, identity.principal_id], |row| {
        Ok((
            row.get::<_, String>(8)?,
            ConversationHistoryReply {
                schema_version: 1,
                reply_id: row.get(0)?,
                input_id: row.get(1)?,
                relation: row.get(2)?,
                lifecycle_stage: row.get(3)?,
                text: bounded_text(row.get::<_, String>(4)?.trim(), MAX_ASSISTANT_TEXT_BYTES),
                instruction_revision: u64::try_from(row.get::<_, i64>(5)?).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        5,
                        rusqlite::types::Type::Integer,
                        Box::new(error),
                    )
                })?,
                execution_epoch: u64::try_from(row.get::<_, i64>(6)?).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        6,
                        rusqlite::types::Type::Integer,
                        Box::new(error),
                    )
                })?,
                created_at: i64::try_from(row.get::<_, u64>(7)?).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        7,
                        rusqlite::types::Type::Integer,
                        Box::new(error),
                    )
                })?,
            },
        ))
    })?;
    let mut grouped = HashMap::new();
    for item in rows {
        let (task_id, item) = item?;
        grouped.entry(task_id).or_insert_with(Vec::new).push(item);
    }
    Ok(grouped)
}

fn load_page_inputs(
    db: &rusqlite::Connection,
    identity: &AuthIdentity,
    page: &str,
) -> anyhow::Result<HashMap<String, Vec<ConversationHistoryInput>>> {
    let mut statement = db.prepare_cached(
        "SELECT input_id, client_message_id, input_seq, content_json, disposition,
                decision_ref, instruction_revision, accepted_at_ts, updated_at_ts, target_task_id
         FROM conversation_inputs
         WHERE target_task_id IN (SELECT value FROM json_each(?1)) AND owner_principal_id = ?2
           AND COALESCE(applied_checkpoint_ref, '') != 'initial_task_payload'
         ORDER BY target_task_id, input_seq ASC",
    )?;
    let rows = statement.query_map(params![page, identity.principal_id], |row| {
        let content_json = row.get::<_, String>(3)?;
        let content = serde_json::from_str::<Vec<ConversationInputContent>>(&content_json)
            .map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    3,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
        let text = content
            .into_iter()
            .filter_map(|item| match item {
                ConversationInputContent::Text { text } => Some(text),
                ConversationInputContent::Attachment { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        Ok((
            row.get::<_, String>(9)?,
            ConversationHistoryInput {
                schema_version: 1,
                input_id: row.get(0)?,
                client_message_id: row.get(1)?,
                input_seq: u64::try_from(row.get::<_, i64>(2)?).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        2,
                        rusqlite::types::Type::Integer,
                        Box::new(error),
                    )
                })?,
                text: bounded_text(text.trim(), MAX_USER_TEXT_BYTES),
                disposition: row.get(4)?,
                decision_ref: row.get(5)?,
                instruction_revision: u64::try_from(row.get::<_, i64>(6)?).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        6,
                        rusqlite::types::Type::Integer,
                        Box::new(error),
                    )
                })?,
                accepted_at: row.get(7)?,
                updated_at: row.get(8)?,
            },
        ))
    })?;
    let mut grouped = HashMap::new();
    for item in rows {
        let (task_id, item) = item?;
        grouped.entry(task_id).or_insert_with(Vec::new).push(item);
    }
    Ok(grouped)
}

fn normalized_conversation_title(value: &str) -> Option<String> {
    let title = value.trim();
    if title.is_empty() || title.chars().count() > MAX_CONVERSATION_TITLE_CHARS {
        return None;
    }
    Some(title.to_string())
}

// Current rows already carry the answer in "text". Skip checkpoints and
// traces while decoding them. Rows without a string answer still use the
// original journal fallback, including its handling of legacy field types.
fn history_result(raw: &str) -> Option<Value> {
    #[derive(Deserialize)]
    struct ResultFields {
        text: String,
        #[serde(default)]
        artifacts: Value,
        #[serde(default)]
        artifact_delivery: Value,
    }

    // A derived struct could also deserialize a positional array. Only
    // objects have named fields in the original task result contract.
    if !raw.trim_start().starts_with('{') {
        return None;
    }
    match serde_json::from_str::<ResultFields>(raw) {
        Ok(fields) => Some(Value::Object(serde_json::Map::from_iter([
            ("text".into(), Value::String(fields.text)),
            ("artifacts".into(), fields.artifacts),
            ("artifact_delivery".into(), fields.artifact_delivery),
        ]))),
        Err(_) => serde_json::from_str(raw).ok(),
    }
}

fn visible_result_text(value: &Value) -> Option<&str> {
    value
        .get("text")
        .and_then(Value::as_str)
        .or_else(|| {
            value
                .pointer("/task_journal/summary/final_answer")
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn attachment_projection(payload: &Value) -> (usize, Vec<String>) {
    let Some(items) = payload.get("attachments").and_then(Value::as_array) else {
        return (0, Vec::new());
    };
    let mut kinds = HashSet::new();
    for item in items {
        if let Some(kind) = item
            .get("kind")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|kind| !kind.is_empty() && kind.len() <= 32)
        {
            kinds.insert(kind.to_string());
        }
    }
    let mut kinds = kinds.into_iter().collect::<Vec<_>>();
    kinds.sort_unstable();
    (items.len(), kinds)
}

fn bounded_machine_ref(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty()
        || value.len() > 128
        || !value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | ':'))
    {
        return None;
    }
    Some(value.to_string())
}

fn bounded_text(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_string()
}

fn body_descriptor(
    task_id: &str,
    field: ConversationBodyField,
    body: &str,
    preview_bytes: usize,
) -> ConversationBodyDescriptor {
    let returned_size_bytes = range_end(body, 0, preview_bytes);
    let complete = returned_size_bytes == body.len();
    let content_sha256 = format!("{:x}", Sha256::digest(body.as_bytes()));
    let continuation = (!complete).then(|| ConversationBodyContinuation {
        kind: "conversation_body_range".to_string(),
        url: format!(
            "/v1/tasks/{task_id}/conversation-body/{}?start_byte={returned_size_bytes}&sha256={content_sha256}",
            field.as_str()
        ),
        next_start_byte: returned_size_bytes,
    });
    ConversationBodyDescriptor {
        schema_version: 1,
        complete,
        original_size_bytes: body.len(),
        returned_size_bytes,
        content_sha256,
        continuation,
    }
}

fn range_end(value: &str, start: usize, max_bytes: usize) -> usize {
    let mut end = start.saturating_add(max_bytes).min(value.len());
    while end > start && !value.is_char_boundary(end) {
        end -= 1;
    }
    if end == start && start < value.len() {
        end = value[start..]
            .char_indices()
            .nth(1)
            .map(|(offset, _)| start + offset)
            .unwrap_or(value.len());
    }
    end
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[derive(Debug)]
struct HistoryCursor {
    created_at: i64,
    task_id: String,
}

fn parse_cursor(raw: &str) -> anyhow::Result<HistoryCursor> {
    let (created_at_raw, task_id) = raw
        .trim()
        .split_once(':')
        .ok_or_else(|| anyhow::anyhow!("conversation_history_cursor_invalid"))?;
    let created_at = created_at_raw
        .parse::<i64>()
        .map_err(|_| anyhow::anyhow!("conversation_history_cursor_invalid"))?;
    if uuid::Uuid::parse_str(task_id).is_err() {
        anyhow::bail!("conversation_history_cursor_invalid");
    }
    Ok(HistoryCursor {
        created_at,
        task_id: task_id.to_string(),
    })
}

#[cfg(test)]
#[path = "conversation_history_tests.rs"]
mod tests;
