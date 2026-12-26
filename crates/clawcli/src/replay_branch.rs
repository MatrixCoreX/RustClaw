//! Offline only. No service client, live session, tool runner or workspace.
use super::{redact_value, validate_replay_bundle, REPLAY_BUNDLE_KIND, REPLAY_SCHEMA_VERSION};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};

const LIMIT: u64 = 16 * 1024 * 1024;

fn reference(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| {
        !s.is_empty()
            && s.len() <= 512
            && !s.starts_with("<redacted:")
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_:./".contains(&b))
    })
}
fn checkpoint<'a>(source: &'a Value, id: &str, task: &str) -> Result<&'a Value> {
    let mut candidates = Vec::new();
    for root in [&source["task"], &source["task"]["result_json"]] {
        for path in [
            "/task_checkpoint",
            "/task_lifecycle/task_checkpoint",
            "/task_journal/trace/task_checkpoint",
            "/task_journal/summary/task_checkpoint",
        ] {
            if let Some(body) = root.pointer(path) {
                candidates.push(body);
            }
        }
    }
    if let Some(events) = source["events"].as_array() {
        for event in events {
            if event["event_type"] != "checkpoint_created" {
                continue;
            }
            if let Some(owner) = event.pointer("/raw/task_id") {
                ensure!(owner == task, "replay_task_mismatch");
            }
            for path in ["/fields/task_checkpoint", "/raw/payload/task_checkpoint"] {
                if let Some(body) = event.pointer(path) {
                    candidates.push(body);
                }
            }
        }
    }
    let mut matches = candidates.into_iter().filter(|v| v["checkpoint_id"] == id);
    let body = matches.next().context("replay_checkpoint_body_missing")?;
    ensure!(matches.all(|v| v == body), "replay_checkpoint_ambiguous");
    ensure!(
        body["schema_version"] == 1 && reference(&body["checkpoint_id"]).is_some(),
        "replay_checkpoint_invalid"
    );
    for owner in [
        body.get("task_id"),
        body.pointer("/boundary_context/task_id"),
    ]
    .into_iter()
    .flatten()
    {
        ensure!(owner == task, "replay_task_mismatch");
    }
    Ok(body)
}

// Retain structured observations only. Never copy session/authorization state,
// pending actions, credential material, runner arguments or continuation handles.
fn data_projection(data: &Value) -> Value {
    match data {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(k, _)| {
                    let key = k.to_ascii_lowercase();
                    ![
                        "approv",
                        "grant",
                        "confirm",
                        "authoriz",
                        "permission",
                        "ticket",
                        "cookie",
                        "credential",
                        "secret",
                        "signature",
                        "policy",
                        "session",
                        "pending",
                        "dispatch",
                        "command",
                        "resume",
                        "capability",
                        "action",
                        "lease",
                        "token",
                        "passwor",
                        "private",
                        "key",
                    ]
                    .iter()
                    .any(|denied| key.contains(denied))
                })
                .map(|(k, v)| (k.clone(), data_projection(v)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(data_projection).collect()),
        _ => data.clone(),
    }
}

fn fork(source: &Value, anchor: &str, omit: Option<usize>) -> Result<Value> {
    validate_replay_bundle(source)?;
    ensure!(
        source.get("branch").is_none(),
        "replay_use_original_checkpoint"
    );
    let task = reference(&source["task_id"]).context("replay_task_id_missing")?;
    if let Some(owner) = source.pointer("/task/task_id") {
        ensure!(owner == task, "replay_task_mismatch");
    }
    let cp = checkpoint(source, anchor, task)?;
    let entries = match cp.get("capability_results") {
        Some(value) => value
            .as_array()
            .context("replay_results_invalid")?
            .as_slice(),
        None => &[],
    };
    ensure!(
        omit.is_none_or(|n| n > 0 && n <= entries.len()),
        "replay_result_index_invalid"
    );
    let mut missing = Vec::new();
    let mut reconciliation = Vec::<String>::new();
    let mut results = Vec::new();
    let mut receipts = Vec::new();
    let pending = &cp["pending_action"];
    let boundary = &cp["boundary_context"];
    let needs_check = pending["kind"] == "mutation_reconciliation"
        || pending["requires_reconciliation"] == true
        || boundary["requires_reconciliation"] == true
        || cp["requires_reconciliation"] == true;
    if needs_check {
        let key = reference(&pending["fingerprint_hash"])
            .or_else(|| reference(&boundary["fingerprint_hash"]));
        reconciliation.push(key.unwrap_or("missing_fingerprint").to_owned());
    } else if !pending.is_null() || !cp["pending_async_job"].is_null() {
        missing.push("pending_result".to_owned());
    }
    for (i, item) in entries.iter().enumerate() {
        let position = i + 1;
        let marker = format!("result:{position}");
        let write = matches!(
            item["effect"].as_str(),
            Some("mutate" | "external" | "write" | "publish")
        ) || item["requires_reconciliation"] == true;
        let provenance = &item["provenance"];
        let fingerprint = reference(&provenance["fingerprint_hash"])
            .or_else(|| reference(&item["fingerprint_hash"]));
        if write || fingerprint.is_some() {
            let receipt = reference(&provenance["receipt_digest"]).filter(|v| {
                let digest = v.strip_prefix("sha256:").unwrap_or(v);
                digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())
            });
            match (fingerprint, receipt) {
                (Some(key), Some(digest))
                    if item["status"] == "ok" && item["requires_reconciliation"] != true =>
                {
                    receipts.push(json!({"fingerprint_hash":key,"receipt_digest":digest}));
                }
                _ => {
                    reconciliation.push(fingerprint.unwrap_or(&marker).to_owned());
                    missing.push(marker);
                    continue;
                }
            }
        }
        if omit == Some(position)
            || reference(&item["capability"]).is_none()
            || reference(&item["status"]).is_none()
            || item["data"].is_null()
            || item["truncated"] == true
        {
            missing.push(marker);
            continue;
        }
        results.push(json!({"ordinal":position,"capability":item["capability"],
            "action":reference(&item["action"]),"status":item["status"],
            "data":data_projection(&redact_value(&item["data"]))}));
    }
    if entries.is_empty() {
        missing.push("capability_results".into());
    }
    // Preserve the pending fingerprint first and the checkpoint order thereafter.
    let mut seen = std::collections::HashSet::new();
    reconciliation.retain(|key| seen.insert(key.clone()));
    let mut completed = Vec::new();
    if let Some(values) = cp.get("completed_side_effect_refs") {
        for value in values.as_array().context("replay_effect_refs_invalid")? {
            completed.push(reference(value).context("replay_effect_ref_invalid")?);
        }
    }
    if cp["completed_side_effect_refs_truncated"] == true {
        reconciliation.push("incomplete_effect_history".into());
    }
    let state = if !reconciliation.is_empty() {
        "waiting_for_reconciliation"
    } else if !missing.is_empty() {
        "missing_evidence"
    } else {
        "recorded_only"
    };
    let id = uuid::Uuid::new_v4().to_string();
    let branch = json!({"source_task_id":task,"checkpoint_id":anchor,
        "checkpoint_sha256":format!("{:x}",Sha256::digest(serde_json::to_vec(cp)?)),
        "external_writes":false,"live_provider":false,"inherited_grants":0,
        "reused_results":results.len(),"omitted_result":omit,"missing_evidence":missing,
        "reconciliation":reconciliation,"recorded_receipts":receipts});
    Ok(
        json!({"schema_version":REPLAY_SCHEMA_VERSION,"bundle_kind":REPLAY_BUNDLE_KIND,
        "event_source":"isolated_checkpoint","replay_mode":"recorded_only","branch":branch,
        "task_id":id,"status":state,"events":[],
        "task":{"task_id":id,"status":state,"task_checkpoint":{
            "schema_version":1,"checkpoint_id":id,"capability_results":results,
            "completed_side_effect_refs":completed,"requires_reconciliation":state=="waiting_for_reconciliation"
        }}}),
    )
}

fn write_fork(path: &Path, anchor: &str, omit: Option<usize>, output: &Path) -> Result<Value> {
    ensure!(fs::metadata(path)?.is_file(), "replay_input_file_required");
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= LIMIT, "replay_branch_input_too_large");
    let source = serde_json::from_slice(&bytes)?;
    let branch = fork(&source, anchor, omit)?;
    let content = serde_json::to_vec_pretty(&branch)?;
    ensure!(
        content.len() as u64 <= LIMIT,
        "replay_branch_output_too_large"
    );
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(output).context("replay_branch_create_new")?;
    if let Err(e) = file.write_all(&content).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(output);
        return Err(e.into());
    }
    Ok(branch)
}

pub(crate) fn run(path: &Path, anchor: &str, omit: Option<usize>, output: &Path) -> Result<()> {
    let value = write_fork(path, anchor, omit, output)?;
    crate::output::print_json_pretty(
        &json!({"task_id":value["task_id"],"status":value["status"],"branch":value["branch"]}),
    );
    Ok(())
}
#[cfg(test)]
#[path = "replay_branch_tests.rs"]
mod tests;
