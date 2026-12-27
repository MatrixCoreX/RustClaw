//! Opt-in, single-hop deltas against a full immutable row of the same task.
//! Offsets refer to uncompressed bytes. No shared, cross-tenant chunk store.
use crate::event_json_storage::{self as storage, StoredJson};
use anyhow::{ensure, Context};
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::{Read, Write},
};

const MAX: usize = 4 * 1024 * 1024;
const MIN: usize = 128 * 1024;
const VERSION: i64 = 4;
const PREFIX: &str = "task_event_payload_";

fn chunks(data: &[u8]) -> impl Iterator<Item = (usize, &[u8])> {
    let mut pos = 0;
    std::iter::from_fn(move || {
        if pos == data.len() {
            return None;
        }
        let start = pos;
        let mut rolling = 0_u64;
        for &byte in &data[pos..] {
            pos += 1;
            rolling =
                (rolling << 1).wrapping_add((byte as u64 + 1).wrapping_mul(0x9E3779B97F4A7C15));
            if pos - start >= 8192 || (pos - start >= 512 && rolling >> 53 == 0) {
                break;
            }
        }
        Some((start, &data[start..pos]))
    })
}

fn patch(base: &[u8], raw: &[u8]) -> anyhow::Result<Vec<u8>> {
    let refs: HashMap<_, _> = chunks(base).map(|(at, data)| (data, at as u32)).collect();
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    for (_, data) in chunks(raw) {
        let offset = refs.get(data).copied().unwrap_or(u32::MAX);
        z.write_all(&offset.to_le_bytes())?;
        z.write_all(&(data.len() as u16).to_le_bytes())?;
        if offset == u32::MAX {
            z.write_all(data)?;
        }
    }
    Ok(z.finish()?)
}

fn apply(base: &[u8], delta: &[u8], size: usize) -> anyhow::Result<Vec<u8>> {
    ensure!(
        (MIN..=MAX).contains(&size) && delta.len() <= MAX,
        "artifact_delta_bounds"
    );
    let mut z = flate2::read::ZlibDecoder::new(delta);
    let mut out = Vec::with_capacity(size);
    while out.len() < size {
        let mut header = [0u8; 6];
        z.read_exact(&mut header)?;
        let index = u32::from_le_bytes(header[..4].try_into()?);
        let len = u16::from_le_bytes(header[4..].try_into()?) as usize;
        let end = out.len() + len;
        ensure!(
            (1..=8192).contains(&len) && end <= size && (end == size || len >= 512),
            "artifact_delta_length"
        );
        if index == u32::MAX {
            let start = out.len();
            out.resize(end, 0);
            z.read_exact(&mut out[start..])?;
        } else {
            let start = index as usize;
            let piece = base
                .get(start..)
                .and_then(|v| v.get(..len))
                .context("artifact_delta_offset")?;
            out.extend_from_slice(piece);
        }
    }
    ensure!(
        z.read(&mut [0u8])? == 0 && z.total_in() == delta.len() as u64,
        "artifact_delta_trailing"
    );
    Ok(out)
}

fn check(id: &str, bytes: &[u8]) -> anyhow::Result<()> {
    ensure!(
        id == format!("{PREFIX}{:x}", Sha256::digest(bytes)),
        "artifact_digest_mismatch"
    );
    Ok(())
}

pub(crate) fn decode(
    db: &Connection,
    task: &str,
    id: &str,
    raw: &str,
    v: i64,
    blob: Option<&[u8]>,
) -> anyhow::Result<String> {
    if v != VERSION {
        return storage::decode(raw, v, blob);
    }
    let b = blob.context("artifact_delta_missing")?;
    ensure!(
        raw == "{}" && b.len() > 40 && b.starts_with(b"EAD1"),
        "artifact_delta_invalid"
    );
    let base_id = format!("{PREFIX}{}", hex::encode(&b[4..36]));
    let size = u32::from_le_bytes(b[36..40].try_into()?) as usize;
    let (json,packed):(String,Vec<u8>)=db.query_row(
        "SELECT payload_json,storage_blob FROM task_event_artifacts WHERE task_id=?1 AND artifact_id=?2 AND storage_version=2 AND payload_bytes<=?3 AND length(storage_blob)<=?3",
        params![task,base_id,MAX as i64],|r|Ok((r.get(0)?,r.get(1)?)))?;
    let base = storage::decode(&json, 2, Some(&packed))?;
    check(&base_id, base.as_bytes())?;
    let result = apply(base.as_bytes(), &b[40..], size)?;
    check(id, &result)?;
    Ok(String::from_utf8(result)?)
}

pub(crate) fn choose(
    db: &Connection,
    task: &str,
    id: &str,
    raw: &str,
    full: StoredJson,
    before: i64,
) -> anyhow::Result<StoredJson> {
    if full.version != 2 || !(MIN..=MAX).contains(&raw.len()) || !id.starts_with(PREFIX) {
        return Ok(full);
    }
    let enabled: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM task_event_chunk_state WHERE key='artifact_delta_v1')",
        [],
        |r| r.get(0),
    )?;
    if !enabled {
        return Ok(full);
    }
    let base: Option<(String, String, Vec<u8>)> = db
        .query_row(
            "SELECT artifact_id,payload_json,storage_blob FROM task_event_artifacts
         WHERE task_id=?1 AND storage_version=2 AND payload_bytes BETWEEN ?2 AND ?3 AND rowid<?4
         AND artifact_id<>?5 AND length(storage_blob)<=?3 ORDER BY rowid DESC LIMIT 1",
            params![task, MIN as i64, MAX as i64, before, id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((anchor, json, packed)) = base else {
        return Ok(full);
    };
    if !anchor.starts_with(PREFIX) {
        return Ok(full);
    }
    let base = storage::decode(&json, 2, Some(&packed))?;
    check(&anchor, base.as_bytes())?;
    let delta = patch(base.as_bytes(), raw.as_bytes())?;
    if (delta.len() + 40) * 4 >= full.blob.as_ref().map_or(0, Vec::len) * 3 {
        return Ok(full);
    }
    let mut blob = b"EAD1".to_vec();
    blob.extend_from_slice(&Sha256::digest(base.as_bytes()));
    blob.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    blob.extend(delta);
    ensure!(
        decode(db, task, id, "{}", VERSION, Some(&blob))? == raw,
        "artifact_delta_roundtrip"
    );
    Ok(StoredJson {
        version: VERSION,
        blob: Some(blob),
        json: "{}".into(),
    })
}

#[cfg(test)]
#[path = "event_artifact_delta_tests.rs"]
mod tests;

// Conversion runs only in the offline tool. Anchors are never converted on
// a second pass while a previously committed row still references them.
pub(crate) fn migrate(db: &mut Connection, pack: bool) -> anyhow::Result<(u64, i64)> {
    if pack {
        db.execute_batch("INSERT OR IGNORE INTO task_event_chunk_state(key) VALUES ('artifact_delta_v1');
            CREATE INDEX IF NOT EXISTS idx_event_artifact_anchor ON task_event_artifacts(task_id,substr(storage_blob,5,32)) WHERE storage_version=4;
            CREATE INDEX IF NOT EXISTS idx_event_artifact_base ON task_event_artifacts(task_id) WHERE storage_version=2;")?;
    } else {
        db.execute(
            "DELETE FROM task_event_chunk_state WHERE key='artifact_delta_v1'",
            [],
        )?;
    }
    let mut cursor = 0i64;
    let mut saved = 0i64;
    let mut changed = 0;
    loop {
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let ids=tx.prepare("SELECT rowid FROM task_event_artifacts WHERE rowid>?1 AND storage_version=?2 AND payload_bytes BETWEEN ?3 AND ?4 ORDER BY rowid LIMIT 4")?
            .query_map(params![cursor,if pack{2}else{VERSION},MIN as i64,MAX as i64],|r|r.get::<_,i64>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        if ids.is_empty() {
            break;
        }
        for row in ids {
            cursor = row;
            let (task,id,json,v,b):(String,String,String,i64,Vec<u8>)=tx.query_row(
              "SELECT task_id,artifact_id,payload_json,storage_version,storage_blob FROM task_event_artifacts WHERE rowid=?1",
              [row],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
            if pack && !id.starts_with(PREFIX) {
                continue;
            }
            let raw = decode(&tx, &task, &id, &json, v, Some(&b))?;
            check(&id, raw.as_bytes())?;
            let next = if pack {
                let referenced:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM task_event_artifacts WHERE task_id=?1 AND storage_version=4 AND substr(storage_blob,5,32)=?2)",params![task,Sha256::digest(raw.as_bytes()).as_slice()],|r|r.get(0))?;
                if referenced {
                    continue;
                }
                choose(
                    &tx,
                    &task,
                    &id,
                    &raw,
                    StoredJson {
                        version: v,
                        json,
                        blob: Some(b.clone()),
                    },
                    row,
                )?
            } else {
                storage::encode(&raw, false)?
            };
            if next.version == v {
                continue;
            }
            ensure!(
                decode(
                    &tx,
                    &task,
                    &id,
                    &next.json,
                    next.version,
                    next.blob.as_deref()
                )? == raw,
                "artifact_restore_verification"
            );
            saved += (b.len() + 2) as i64
                - (next.json.len() + next.blob.as_ref().map_or(0, Vec::len)) as i64;
            tx.execute("UPDATE task_event_artifacts SET payload_json=?1,storage_version=?2,storage_blob=?3 WHERE rowid=?4",params![next.json,next.version,next.blob,row])?;
            changed += 1;
        }
        tx.commit()?;
    }
    if !pack {
        let remaining: i64 = db.query_row(
            "SELECT count(*) FROM task_event_artifacts WHERE storage_version=4",
            [],
            |r| r.get(0),
        )?;
        ensure!(remaining == 0, "artifact_restore_incomplete");
    }
    Ok((changed, saved))
}
