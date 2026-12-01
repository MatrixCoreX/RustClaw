use std::fs::{self, DirBuilder};
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use claw_core::channel_event_admission::sha256_hex;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde_json::Value;
use tokio::sync::Notify;

use super::{admit_and_dispatch_event, provider_event_id, AppState, EventDispatchOutcome};

const MAX_EVENT_BYTES: usize = 512 * 1024;
const MAX_EVENTS: u32 = 512;
const KEY_BYTES: usize = 32;

pub(super) struct EventInbox {
    connection: Mutex<Connection>,
    key: LessSafeKey,
    ready: Notify,
}

struct QueuedEvent {
    id: String,
    digest: String,
    ciphertext: Vec<u8>,
    attempts: u32,
}

impl EventInbox {
    pub(super) fn open(workspace: &Path, account_id: &str) -> Result<Self> {
        let runtime_data = workspace.join("data/feishud");
        fs::create_dir_all(&runtime_data)?;
        // macOS runtime paths can start with aliases such as /var. Resolve
        // the runtime directory before applying no-follow to the inbox.
        let root = fs::canonicalize(&runtime_data)?.join("ingress");
        create_private_directory(&root)?;
        let root = root.join(sha256_hex(account_id.as_bytes()));
        create_private_directory(&root)?;
        let key = UnboundKey::new(&AES_256_GCM, &read_or_create_key(&root)?)
            .map(LessSafeKey::new)
            .map_err(|_| anyhow!("event inbox key invalid"))?;
        let connection = Connection::open_with_flags(
            root.join("events.sqlite"),
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        connection.busy_timeout(Duration::from_millis(250))?;
        connection.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=FULL;
             CREATE TABLE IF NOT EXISTS inbound_events (
                 event_id TEXT NOT NULL PRIMARY KEY,
                 digest TEXT NOT NULL,
                 ciphertext BLOB NOT NULL,
                 attempts INTEGER NOT NULL DEFAULT 0,
                 next_attempt_ts INTEGER NOT NULL DEFAULT 0
             );",
        )?;
        Ok(Self {
            connection: Mutex::new(connection),
            key,
            ready: Notify::new(),
        })
    }

    /// Returning successfully lets the WebSocket SDK acknowledge the event.
    pub(super) fn enqueue_provider_payload(&self, payload: &[u8]) -> Result<()> {
        if payload.len() > MAX_EVENT_BYTES {
            bail!("event inbox limits exceeded");
        }
        let body: Value = serde_json::from_slice(payload)?;
        let id = provider_event_id(&body).context("event inbox provider event id missing")?;
        self.enqueue(&id, payload)
    }

    fn enqueue(&self, id: &str, payload: &[u8]) -> Result<()> {
        if id.is_empty()
            || id.len() > 512
            || id.bytes().any(|byte| byte.is_ascii_control())
            || payload.len() > MAX_EVENT_BYTES
        {
            bail!("event inbox limits exceeded");
        }
        let digest = sha256_hex(payload);
        let mut db = self.db()?;
        let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = transaction
            .query_row(
                "SELECT digest FROM inbound_events WHERE event_id = ?1",
                [id],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        if let Some(existing) = existing {
            if existing != digest {
                bail!("event inbox payload conflict");
            }
            return Ok(());
        }
        let count: u32 =
            transaction.query_row("SELECT count(*) FROM inbound_events", [], |row| row.get(0))?;
        if count >= MAX_EVENTS {
            bail!("event inbox full");
        }
        let nonce = random_bytes::<NONCE_LEN>()?;
        let mut ciphertext = payload.to_vec();
        self.key
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(id.as_bytes()),
                &mut ciphertext,
            )
            .map_err(|_| anyhow!("event inbox seal failed"))?;
        let mut entry = nonce.to_vec();
        entry.extend_from_slice(&ciphertext);
        transaction.execute(
            "INSERT INTO inbound_events(event_id, digest, ciphertext) VALUES (?1, ?2, ?3)",
            params![id, digest, entry],
        )?;
        transaction.commit()?;
        self.ready.notify_one();
        Ok(())
    }

    fn next(&self, now: u64) -> Result<Option<QueuedEvent>> {
        Ok(self
            .db()?
            .query_row(
                "SELECT event_id, digest, ciphertext, attempts FROM inbound_events
             WHERE next_attempt_ts <= ?1 ORDER BY rowid LIMIT 1",
                [now],
                |row| {
                    Ok(QueuedEvent {
                        id: row.get(0)?,
                        digest: row.get(1)?,
                        ciphertext: row.get(2)?,
                        attempts: row.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    fn payload(&self, event: &QueuedEvent) -> Result<Vec<u8>> {
        if event.ciphertext.len() < NONCE_LEN || event.ciphertext.len() > MAX_EVENT_BYTES + 32 {
            bail!("event inbox ciphertext invalid");
        }
        let (nonce, ciphertext) = event.ciphertext.split_at(NONCE_LEN);
        let mut plaintext = ciphertext.to_vec();
        let nonce =
            Nonce::assume_unique_for_key(nonce.try_into().context("invalid event inbox nonce")?);
        let decoded = self
            .key
            .open_in_place(nonce, Aad::from(event.id.as_bytes()), &mut plaintext)
            .map_err(|_| anyhow!("event inbox cannot authenticate payload"))?;
        let length = decoded.len();
        if sha256_hex(decoded) != event.digest {
            bail!("event inbox payload digest mismatch");
        }
        plaintext.truncate(length);
        Ok(plaintext)
    }

    fn finish(&self, event: &QueuedEvent) -> Result<()> {
        self.db()?.execute(
            "DELETE FROM inbound_events WHERE event_id = ?1 AND digest = ?2",
            params![event.id, event.digest],
        )?;
        Ok(())
    }

    fn defer(&self, event: &QueuedEvent, now: u64, lease_until: Option<u64>) -> Result<()> {
        let delay = (5_u64 << event.attempts.min(6)).min(300);
        let next_attempt = lease_until
            .unwrap_or_else(|| now.saturating_add(delay))
            .max(now.saturating_add(1));
        self.db()?.execute(
            "UPDATE inbound_events SET attempts = ?3, next_attempt_ts = ?4
             WHERE event_id = ?1 AND digest = ?2",
            params![
                event.id,
                event.digest,
                event.attempts.saturating_add(1),
                next_attempt
            ],
        )?;
        Ok(())
    }

    async fn wait(&self) {
        let _ = tokio::time::timeout(Duration::from_secs(5), self.ready.notified()).await;
    }

    fn db(&self) -> Result<MutexGuard<'_, Connection>> {
        self.connection
            .lock()
            .map_err(|_| anyhow!("event inbox lock unavailable"))
    }
}

pub(super) async fn drain(state: AppState, inbox: Arc<EventInbox>) {
    loop {
        let event = match inbox.next(now_seconds()) {
            Ok(Some(event)) => event,
            Ok(None) => {
                inbox.wait().await;
                continue;
            }
            Err(error) => {
                tracing::warn!(%error, "feishu event inbox read failed");
                inbox.wait().await;
                continue;
            }
        };
        let result = match dispatch(&state, &inbox, &event).await {
            Ok(EventDispatchOutcome::Complete) => inbox.finish(&event),
            Ok(EventDispatchOutcome::InProgress(lease_until)) => {
                inbox.defer(&event, now_seconds(), lease_until)
            }
            Err(error) => {
                tracing::warn!(%error, "feishu event inbox dispatch deferred");
                inbox.defer(&event, now_seconds(), None)
            }
        };
        if let Err(error) = result {
            tracing::warn!(%error, "feishu event inbox update failed");
            inbox.wait().await;
        }
    }
}

async fn dispatch(
    state: &AppState,
    inbox: &EventInbox,
    event: &QueuedEvent,
) -> Result<EventDispatchOutcome> {
    let raw = inbox.payload(event)?;
    let body = serde_json::from_slice(&raw)?;
    Ok(admit_and_dispatch_event(state.clone(), body, &raw, None, None).await?)
}

fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| anyhow!("event inbox randomness unavailable"))?;
    Ok(bytes)
}

fn create_private_directory(path: &Path) -> Result<()> {
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() {
        bail!("event inbox directory invalid");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            bail!("event inbox directory permissions invalid");
        }
    }
    Ok(())
}

fn read_or_create_key(root: &Path) -> Result<[u8; KEY_BYTES]> {
    let path = root.join("inbox.key");
    if !path.exists() {
        if root.join("events.sqlite").exists() && !path.exists() {
            bail!("event inbox key missing for an existing database");
        }
        let mut temporary = tempfile::NamedTempFile::new_in(root)?;
        temporary.write_all(&random_bytes::<KEY_BYTES>()?)?;
        temporary.as_file().sync_all()?;
        match temporary.persist_noclobber(&path) {
            Ok(_) =>
            {
                #[cfg(unix)]
                if let Err(error) = fs::File::open(root)?.sync_all() {
                    if !(cfg!(target_os = "macos")
                        && error.kind() == std::io::ErrorKind::InvalidInput)
                    {
                        return Err(error.into());
                    }
                }
            }
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.error.into()),
        }
    }
    let metadata = fs::symlink_metadata(&path)?;
    if !metadata.is_file() || metadata.len() != KEY_BYTES as u64 {
        bail!("event inbox key file invalid");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            bail!("event inbox key permissions invalid");
        }
    }
    fs::read(path)?
        .try_into()
        .map_err(|_| anyhow!("event inbox key invalid"))
}

#[cfg(test)]
#[path = "event_inbox_tests.rs"]
mod tests;
