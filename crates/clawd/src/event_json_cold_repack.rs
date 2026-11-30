//! Improve compression of existing immutable cold chunks without changing the
//! codec or the event index, payload hashes, or retention transactions.
use super::event_json_storage;
use anyhow::ensure;
use rusqlite::{params, Connection, TransactionBehavior};
use sha2::{Digest, Sha256};

const ROWS_PER_BATCH: u32 = 8;
const MAX_COMPRESS_INPUT: usize = 512 * 1024;

pub(super) fn ensure_schema(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS task_event_cold_repack (
             singleton INTEGER PRIMARY KEY CHECK(singleton=1),
             last_rowid INTEGER NOT NULL,
             repacked_rows INTEGER NOT NULL DEFAULT 0,
             saved_bytes INTEGER NOT NULL DEFAULT 0
         );
         INSERT OR IGNORE INTO task_event_cold_repack(singleton,last_rowid) VALUES(1,0);",
    )
}

#[derive(Default)]
pub(crate) struct Report {
    pub rows: u32,
    pub saved_bytes: usize,
}

pub(crate) fn batch(db: &mut Connection) -> anyhow::Result<Report> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let start: i64 = tx.query_row(
        "SELECT last_rowid FROM task_event_cold_repack WHERE singleton=1",
        [],
        |row| row.get(0),
    )?;
    let rows = tx
        .prepare(
            "SELECT rowid,length(payload_json) + COALESCE(length(storage_blob),0)
             FROM task_event_chunks WHERE rowid>?1 AND storage_version IN (1,2) ORDER BY rowid LIMIT ?2",
        )?
        .query_map(params![start, ROWS_PER_BATCH], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, usize>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if rows.is_empty() {
        return Ok(Report::default());
    }

    let mut last = start;
    let mut report = Report::default();
    for (rowid, size) in rows {
        last = rowid;
        if size > MAX_COMPRESS_INPUT {
            continue;
        }
        let (digest, json, version, blob): (Vec<u8>, String, i64, Option<Vec<u8>>) = tx
            .query_row(
                "SELECT chunk_id,payload_json,storage_version,storage_blob FROM task_event_chunks WHERE rowid=?1",
                [rowid],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
        let raw = event_json_storage::decode(&json, version, blob.as_deref())?;
        ensure!(
            Sha256::digest(raw.as_bytes()).as_slice() == digest.as_slice(),
            "event_cold_repack_digest_mismatch"
        );
        if raw.len() > MAX_COMPRESS_INPUT {
            continue;
        }
        let packed = event_json_storage::encode_cold(&raw)?;
        let old_size = json.len() + blob.as_ref().map_or(0, Vec::len);
        let new_size = packed.json.len() + packed.blob.as_ref().map_or(0, Vec::len);
        if new_size >= old_size {
            continue;
        }
        ensure!(
            event_json_storage::decode(&packed.json, packed.version, packed.blob.as_deref())?
                == raw,
            "event_cold_repack_roundtrip_mismatch"
        );
        tx.execute(
            "UPDATE task_event_chunks SET payload_json=?2,storage_version=?3,storage_blob=?4 WHERE rowid=?1",
            params![rowid, packed.json, packed.version, packed.blob],
        )?;
        report.rows += 1;
        report.saved_bytes += old_size - new_size;
    }
    tx.execute(
        "UPDATE task_event_cold_repack SET last_rowid=?1,repacked_rows=repacked_rows+?2,
                  saved_bytes=saved_bytes+?3 WHERE singleton=1",
        params![last, report.rows, report.saved_bytes as i64],
    )?;
    tx.commit()?;
    Ok(report)
}

#[cfg(test)]
#[path = "event_json_cold_repack_tests.rs"]
mod tests;
