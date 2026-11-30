//! Immutable cold payloads. The main database retains the content digest and
//! the retention index, and only publishes a pointer after the sidecar commits.
use super::event_json_storage;
use anyhow::{ensure, Context};
use rusqlite::{params, Connection, OpenFlags, TransactionBehavior};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

pub(super) const EXTERNAL_CODEC: i64 = 4;
const EXTERNAL_EPOCH: i64 = 1;
type Payload = (String, i64, Option<Vec<u8>>);

fn path(db: &Connection) -> anyhow::Result<PathBuf> {
    let filename = db
        .path()
        .filter(|p| !p.is_empty())
        .context("cold_event_database_path_required")?;
    Ok(companion_path(Path::new(filename)))
}

pub(crate) fn companion_path(database: &Path) -> PathBuf {
    let mut name = database.as_os_str().to_owned();
    name.push(".cold-events.sqlite3");
    PathBuf::from(name)
}

fn open(db: &Connection, flags: OpenFlags) -> anyhow::Result<Connection> {
    let path = path(db)?;
    ensure!(!path.is_symlink(), "cold_event_sidecar_symlink");
    let sidecar =
        Connection::open_with_flags(path, flags).context("cold_event_sidecar_unavailable")?;
    sidecar.busy_timeout(Duration::from_secs(5))?;
    Ok(sidecar)
}

fn read_payload(sidecar: &Connection, digest: &[u8]) -> anyhow::Result<Payload> {
    Ok(sidecar
        .query_row(
            "SELECT payload_json,storage_version,storage_blob FROM cold_chunks WHERE chunk_id=?1",
            [digest],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .context("cold_event_payload_unavailable")?)
}

pub(super) fn read(db: &Connection, digest: &[u8]) -> anyhow::Result<Payload> {
    read_payload(&open(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?, digest)
}

pub(crate) fn verify_startup(db: &Connection) -> anyhow::Result<()> {
    let epoch: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if epoch == 0 {
        return Ok(());
    }
    ensure!(
        epoch == EXTERNAL_EPOCH,
        "runtime_database_epoch_unsupported"
    );
    let sidecar = open(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let expected: i64 = sidecar.pragma_query_value(None, "user_version", |row| row.get(0))?;
    ensure!(
        expected == EXTERNAL_EPOCH,
        "cold_event_sidecar_schema_unsupported"
    );
    Ok(())
}

fn verified_bytes(payload: &Payload, digest: &[u8]) -> anyhow::Result<String> {
    let (json, codec, blob) = payload;
    ensure!(matches!(codec, 1 | 2), "cold_event_payload_codec_invalid");
    let raw = event_json_storage::decode(json, *codec, blob.as_deref())?;
    ensure!(
        Sha256::digest(raw.as_bytes()).as_slice() == digest,
        "cold_event_payload_digest_mismatch"
    );
    Ok(raw)
}

/// Each sidecar commit is durable before a main SQLite transaction can expose
/// its pointers. Interruption leaves at most unused immutable rows in the sidecar.
pub(crate) fn transfer(
    db: &mut Connection,
    externalize: bool,
    cursor: i64,
    batch: usize,
) -> anyhow::Result<(i64, usize, usize)> {
    let epoch: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    ensure!(
        matches!(epoch, 0 | EXTERNAL_EPOCH),
        "runtime_database_epoch_unsupported"
    );
    if !externalize && epoch == 0 {
        return Ok((cursor, 0, 0));
    }
    let mut flags = OpenFlags::SQLITE_OPEN_READ_ONLY;
    if externalize {
        flags = OpenFlags::SQLITE_OPEN_READ_WRITE;
        if epoch == 0 && !path(db)?.exists() {
            let mut file = std::fs::OpenOptions::new();
            file.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                file.mode(0o600);
            }
            file.open(path(db)?)?;
        }
    }
    let mut sidecar = open(db, flags)?;
    if externalize {
        sidecar.pragma_update(None, "journal_mode", "DELETE")?;
        sidecar.pragma_update(None, "synchronous", "EXTRA")?;
        let version: i64 = sidecar.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if epoch == 0 && version == 0 {
            sidecar.execute_batch(
                "CREATE TABLE IF NOT EXISTS cold_chunks(
                    chunk_id BLOB PRIMARY KEY, payload_json TEXT NOT NULL,
                    storage_version INTEGER NOT NULL, storage_blob BLOB
                ) WITHOUT ROWID;
                PRAGMA user_version=1;",
            )?;
        }
    }
    let sidecar_epoch: i64 = sidecar.pragma_query_value(None, "user_version", |row| row.get(0))?;
    ensure!(
        sidecar_epoch == EXTERNAL_EPOCH,
        "cold_event_sidecar_schema_unsupported"
    );
    let hot = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let rows = hot
        .prepare(
            "SELECT rowid,chunk_id,payload_json,storage_version,storage_blob FROM task_event_chunks
         WHERE rowid>?1 AND ((?2 AND storage_version IN (1,2)) OR (NOT ?2 AND storage_version=4))
         ORDER BY rowid LIMIT ?3",
        )?
        .query_map(params![cursor, externalize, batch.clamp(1, 8)], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                (row.get(2)?, row.get(3)?, row.get(4)?),
            ))
        })?
        .collect::<rusqlite::Result<Vec<(_, _, Payload)>>>()?;
    let mut last = cursor;
    let mut bytes = 0;
    if externalize {
        let cold = sidecar.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (rowid, digest, payload) in &rows {
            let (json, codec, blob) = payload;
            let before = verified_bytes(payload, digest)?;
            cold.execute(
                "INSERT OR IGNORE INTO cold_chunks VALUES(?1,?2,?3,?4)",
                params![digest, json, codec, blob],
            )?;
            ensure!(
                verified_bytes(&read_payload(&cold, digest)?, digest)? == before,
                "cold_event_sidecar_roundtrip_mismatch"
            );
            hot.execute(
                "UPDATE task_event_chunks SET payload_json='{}',storage_version=4,storage_blob=NULL WHERE rowid=?1",
                [rowid],
            )?;
            last = *rowid;
            bytes += json.len() + blob.as_ref().map_or(0, Vec::len);
        }
        cold.commit()?;
        if !rows.is_empty() {
            // Sync the directory entry before the first ever external pointer.
            if epoch == 0 {
                let sidecar_path = path(&hot)?;
                let parent = sidecar_path
                    .parent()
                    .context("cold_event_sidecar_parent_missing")?;
                std::fs::File::open(parent)?.sync_all()?;
                hot.pragma_update(None, "user_version", EXTERNAL_EPOCH)?;
            }
        }
    } else {
        for (rowid, digest, _) in &rows {
            let payload = read_payload(&sidecar, digest)?;
            verified_bytes(&payload, digest)?;
            let (json, codec, blob) = payload;
            bytes += json.len() + blob.as_ref().map_or(0, Vec::len);
            hot.execute(
                "UPDATE task_event_chunks SET payload_json=?2,storage_version=?3,storage_blob=?4 WHERE rowid=?1",
                params![rowid, json, codec, blob],
            )?;
            last = *rowid;
        }
        if rows.is_empty() {
            let external: bool = hot.query_row(
                "SELECT EXISTS(SELECT 1 FROM task_event_chunks WHERE storage_version=4)",
                [],
                |row| row.get(0),
            )?;
            ensure!(!external, "cold_event_inline_incomplete");
            hot.pragma_update(None, "user_version", 0)?;
        }
    }
    hot.commit()?;
    Ok((last, rows.len(), bytes))
}

pub(crate) fn copy_for_vacuum(db: &Connection, destination: &Path) -> anyhow::Result<()> {
    let epoch: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    verify_startup(db)?;
    if epoch == EXTERNAL_EPOCH {
        let output = companion_path(destination);
        ensure!(
            !output.exists() && !output.is_symlink(),
            "cold_event_vacuum_output_exists"
        );
        let sidecar = open(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        sidecar.execute(
            "VACUUM INTO ?1",
            [output.to_str().context("cold_event_path_invalid")?],
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&output, std::fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(())
}

/// Remove orphan payloads only while existing history readers are stopped.
pub(crate) fn prune(db: &mut Connection) -> anyhow::Result<usize> {
    let mut sidecar = open(db, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let hot = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut cursor = Vec::new();
    let mut removed = 0;
    loop {
        let tx = sidecar.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let keys = tx
            .prepare(
                "SELECT chunk_id FROM cold_chunks WHERE chunk_id>?1 ORDER BY chunk_id LIMIT 128",
            )?
            .query_map([&cursor], |row| row.get::<_, Vec<u8>>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if keys.is_empty() {
            break;
        }
        for key in &keys {
            let live: bool = hot.query_row(
                "SELECT EXISTS(SELECT 1 FROM task_event_chunks WHERE chunk_id=?1 AND storage_version=4)",
                [key], |row| row.get(0),
            )?;
            if !live {
                removed += tx.execute("DELETE FROM cold_chunks WHERE chunk_id=?1", [key])?;
            }
        }
        tx.commit()?;
        cursor = keys.into_iter().last().unwrap_or_default();
    }
    hot.commit()?;
    Ok(removed)
}
