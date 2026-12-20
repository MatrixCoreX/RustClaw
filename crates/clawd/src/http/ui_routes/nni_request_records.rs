const NNI_REQUEST_RECORD_HISTORY_LIMIT: usize = 500;
const NNI_LOG_FILE_NAME: &str = "nni.log";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct NniRequestRecord {
    id: u64,
    request_kind: String,
    #[serde(default)]
    task_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_nni_request_client_label")]
    user_key: Option<String>,
    #[serde(default)]
    device_pubkey: Option<String>,
    #[serde(default)]
    node_url: Option<String>,
    #[serde(default)]
    compliant: Option<bool>,
    status: String,
    #[serde(default)]
    error_code: Option<String>,
    #[serde(default)]
    created_at_ts: Option<u64>,
    #[serde(default)]
    signature_present: bool,
    #[serde(default)]
    challenge_present: bool,
}

fn deserialize_nni_request_client_label<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(
        Option::<String>::deserialize(deserializer)?.filter(|value| {
            matches!(
                value.as_str(),
                NNI_HEARTBEAT_USER_KEY | NNI_CONTROL_CLIENT_ID
            )
        }),
    )
}

fn nni_request_record(request_kind: &str, status: &str) -> NniRequestRecord {
    NniRequestRecord {
        id: 0,
        request_kind: request_kind.to_string(),
        task_id: None,
        user_key: None,
        device_pubkey: None,
        node_url: None,
        compliant: None,
        status: status.to_string(),
        error_code: None,
        created_at_ts: None,
        signature_present: false,
        challenge_present: false,
    }
}

fn record_nni_request_event(state: &AppState, record: NniRequestRecord) {
    let _ = write_nni_request_record(state, record);
}

fn write_nni_request_record(state: &AppState, mut record: NniRequestRecord) -> anyhow::Result<()> {
    if record.created_at_ts.is_none() {
        record.created_at_ts = Some(u64::try_from(current_unix_ts()).unwrap_or_default());
    }
    record.user_key = record.user_key.filter(|value| {
        matches!(
            value.as_str(),
            NNI_HEARTBEAT_USER_KEY | NNI_CONTROL_CLIENT_ID
        )
    });
    append_nni_log_event(state, "request_record", serde_json::to_value(record)?)
}

fn read_nni_request_records(state: &AppState) -> anyhow::Result<Vec<NniRequestRecord>> {
    let mut records = read_nni_request_records_from_log(state)?;
    records.sort_by(|left, right| {
        let ts_order = right
            .created_at_ts
            .unwrap_or_default()
            .cmp(&left.created_at_ts.unwrap_or_default());
        ts_order.then_with(|| right.id.cmp(&left.id))
    });
    records.truncate(NNI_REQUEST_RECORD_HISTORY_LIMIT);
    Ok(records)
}

fn clear_nni_request_records(state: &AppState) -> anyhow::Result<Value> {
    let existing_count = read_nni_request_records(state)?.len();
    rewrite_nni_log_without_event_kinds(state, &["request_record"])?;
    Ok(json!({
        "status": "nni_request_records_cleared",
        "deleted_records": existing_count,
        "log_path": nni_log_path(state).display().to_string(),
    }))
}

fn nni_log_path(state: &AppState) -> PathBuf {
    state
        .skill_rt
        .workspace_root
        .join("logs")
        .join(NNI_LOG_FILE_NAME)
}

fn append_nni_log_event(state: &AppState, event_kind: &str, payload: Value) -> anyhow::Result<()> {
    nni_history::append(&nni_log_path(state), event_kind, payload)
}

fn append_nni_log_event_best_effort(state: &AppState, event_kind: &str, payload: Value) {
    let _ = append_nni_log_event(state, event_kind, payload);
}

fn read_nni_log_payloads(state: &AppState, event_kind: &str) -> anyhow::Result<Vec<Value>> {
    nni_history::read(&nni_log_path(state), event_kind)
}

fn read_nni_request_records_from_log(state: &AppState) -> anyhow::Result<Vec<NniRequestRecord>> {
    Ok(read_nni_log_payloads(state, "request_record")?
        .into_iter()
        .filter_map(|payload| serde_json::from_value::<NniRequestRecord>(payload).ok())
        .collect())
}

fn rewrite_nni_log_without_event_kinds(
    state: &AppState,
    event_kinds: &[&str],
) -> anyhow::Result<()> {
    nni_history::clear(&nni_log_path(state), event_kinds)
}

mod nni_history {
    use anyhow::Result;
    use serde_json::{json, Value};
    use std::{
        collections::VecDeque,
        fs::{self, File, OpenOptions},
        io::{BufRead, BufReader, Seek, SeekFrom, Write},
        path::{Path, PathBuf},
        sync::Mutex,
    };
    const DIAGNOSTIC_LIMIT: u64 = 4 * 1024 * 1024;
    const REQUEST: &str = "request_record";
    const ERROR: &str = "heartbeat_error_record";
    // The runtime has a single workspace. Keep just its bounded display index.
    static INDEX: Mutex<Option<History>> = Mutex::new(None);
    #[derive(Default)]
    struct History {
        path: PathBuf,
        offset: u64,
        high: u64,
        requests: VecDeque<Value>,
        errors: VecDeque<Value>,
        modified: Option<std::time::SystemTime>,
    }
    impl History {
        fn record(&mut self, kind: &str, value: Value) {
            let (queue, limit) = match kind {
                REQUEST => (&mut self.requests, super::NNI_REQUEST_RECORD_HISTORY_LIMIT),
                ERROR => (&mut self.errors, super::NNI_HEARTBEAT_ERROR_HISTORY_LIMIT),
                _ => return,
            };
            self.high = self.high.max(value["id"].as_u64().unwrap_or(0));
            if queue.len() >= limit {
                queue.pop_front();
            }
            queue.push_back(value);
        }
        fn sync(&mut self, path: &Path) -> Result<()> {
            let file = match File::open(path) {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    *self = Self::default();
                    self.path = path.to_owned();
                    return Ok(());
                }
                Err(e) => return Err(e.into()),
            };
            let meta = file.metadata()?;
            let modified = meta.modified().ok();
            if self.path != path
                || meta.len() < self.offset
                || (meta.len() == self.offset && self.modified != modified)
            {
                *self = Self {
                    path: path.to_owned(),
                    ..Self::default()
                };
            }
            if meta.len() == self.offset {
                return Ok(());
            }
            let mut reader = BufReader::new(file);
            reader.seek(SeekFrom::Start(self.offset))?;
            let mut line = Vec::new();
            loop {
                line.clear();
                let n = reader.read_until(b'\n', &mut line)?;
                if n == 0 {
                    break;
                }
                self.offset += n as u64;
                if ![REQUEST, ERROR]
                    .iter()
                    .any(|k| line.windows(k.len()).any(|part| part == k.as_bytes()))
                {
                    continue;
                }
                if let Ok(mut v) = serde_json::from_slice::<Value>(&line) {
                    let payload = v.get_mut("payload").map(Value::take);
                    if let (Some(kind), Some(payload)) = (v["event_kind"].as_str(), payload) {
                        self.record(kind, payload);
                    }
                }
            }
            self.modified = modified;
            Ok(())
        }
    }

    fn with_index<T>(path: &Path, op: impl FnOnce(&mut History) -> Result<T>) -> Result<T> {
        fs::create_dir_all(path.parent().unwrap())?;
        let mut guard = INDEX.lock().unwrap_or_else(|e| e.into_inner());
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path.with_extension("log.lock"))?;
        fs2::FileExt::lock_exclusive(&lock)?;
        op(guard.get_or_insert_with(History::default))
    }
    fn write_line(path: &Path, bytes: &[u8]) -> Result<()> {
        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let mut f = opts.open(path)?;
        f.write_all(bytes)?;
        Ok(())
    }
    pub(super) fn append(path: &Path, kind: &str, mut payload: Value) -> Result<()> {
        with_index(path, |idx| {
            let history = matches!(kind, REQUEST | ERROR);
            if history {
                anyhow::ensure!(payload.is_object(), "nni_history_invalid_record");
                idx.sync(path)?;
                payload["id"] = json!(idx
                    .high
                    .checked_add(1)
                    .ok_or_else(|| anyhow::anyhow!("nni_history_id_overflow"))?);
            }
            let mut bytes = serde_json::to_vec(
                &json!({"ts":super::current_unix_ts(),"event_kind":kind,"payload":payload}),
            )?;
            bytes.push(b'\n');
            if kind == "signature_helper_result" {
                let trace = path.with_extension("signature.log");
                if trace.metadata().is_ok_and(|m| m.len() >= DIAGNOSTIC_LIMIT) {
                    fs::rename(&trace, path.with_extension("signature.previous.log"))?;
                }
                return write_line(&trace, &bytes);
            }
            write_line(path, &bytes)?;
            if history {
                idx.record(kind, payload);
                idx.offset += bytes.len() as u64;
                idx.modified = path.metadata()?.modified().ok();
            }
            Ok(())
        })
    }
    pub(super) fn read(path: &Path, kind: &str) -> Result<Vec<Value>> {
        with_index(path, |idx| {
            idx.sync(path)?;
            let queue = match kind {
                REQUEST => &idx.requests,
                ERROR => &idx.errors,
                _ => anyhow::bail!("nni_history_unknown_kind"),
            };
            Ok(queue.iter().cloned().collect())
        })
    }
    pub(super) fn clear(path: &Path, kinds: &[&str]) -> Result<()> {
        with_index(path, |idx| {
            let file = match File::open(path) {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(e.into()),
            };
            let mut output = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
            let mut reader = BufReader::new(file);
            let mut line = Vec::new();
            while reader.read_until(b'\n', &mut line)? > 0 {
                let remove = serde_json::from_slice::<Value>(&line)
                    .ok()
                    .and_then(|v| v["event_kind"].as_str().map(|k| kinds.contains(&k)))
                    .unwrap_or(false);
                if !remove {
                    output.write_all(&line)?;
                }
                line.clear();
            }
            output.as_file().sync_all()?;
            output.persist(path)?;
            *idx = History::default();
            Ok(())
        })
    }
}
