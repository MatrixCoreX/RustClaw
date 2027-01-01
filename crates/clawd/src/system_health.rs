use crate::AppState;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use rusqlite::OptionalExtension;
#[cfg(not(target_os = "linux"))]
use std::process::Command as StdCommand;

pub(crate) fn current_rss_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        current_rss_bytes_from_status_path("/proc/self/status")
    }
    #[cfg(not(target_os = "linux"))]
    {
        DaemonProcessSnapshot::capture().current_rss_bytes()
    }
}

#[derive(Default)]
pub(crate) struct DaemonProcessSnapshot {
    processes: Option<Vec<ProcessSnapshot>>,
}

// Coalesce only overlapping scans. No identities, task counts or channel data
// are shared. A completed scan is never held for the next polling interval.
type ProcessScan = OnceLock<Arc<DaemonProcessSnapshot>>;
static IN_FLIGHT_SCAN: Mutex<Weak<ProcessScan>> = Mutex::new(Weak::new());

fn join_scan(slot: &Mutex<Weak<ProcessScan>>) -> Arc<ProcessScan> {
    let mut guard = slot.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(scan) = guard.upgrade().filter(|scan| scan.get().is_none()) {
        return scan;
    }
    let scan = Arc::new(OnceLock::new());
    *guard = Arc::downgrade(&scan);
    scan
}

impl DaemonProcessSnapshot {
    /// Only for the dashboard. Control operations must use the unfiltered scan.
    pub(crate) fn capture_shared_health() -> Arc<Self> {
        let scan = join_scan(&IN_FLIGHT_SCAN);
        Arc::clone(scan.get_or_init(|| {
            #[cfg(target_os = "linux")]
            let processes = linux_dashboard_processes(std::path::Path::new("/proc"));
            #[cfg(not(target_os = "linux"))]
            let processes = process_snapshots();
            Arc::new(Self {
                processes: processes.ok(),
            })
        }))
    }

    pub(crate) fn capture() -> Self {
        Self {
            processes: process_snapshots().ok(),
        }
    }

    pub(crate) fn stats(&self, process_name: &str) -> Option<(usize, u64)> {
        let mut count = 0usize;
        let mut total_rss_bytes = 0u64;
        for proc in self.processes.as_ref()? {
            if process_name_matches(proc, process_name) {
                count += 1;
                total_rss_bytes = total_rss_bytes.saturating_add(proc.rss_bytes.unwrap_or(0));
            }
        }
        Some((count, total_rss_bytes))
    }

    pub(crate) fn current_rss_bytes(&self) -> Option<u64> {
        self.processes
            .as_ref()?
            .iter()
            .find(|proc| proc.pid == std::process::id())
            .and_then(|proc| proc.rss_bytes)
    }
}

pub(crate) fn telegramd_process_stats() -> Option<(usize, u64)> {
    daemon_process_stats("telegramd")
}

pub(crate) fn channel_gateway_process_stats() -> Option<(usize, u64)> {
    daemon_process_stats("channel-gateway")
}

pub(crate) fn whatsappd_process_stats() -> Option<(usize, u64)> {
    daemon_process_stats("whatsappd")
}

pub(crate) fn wa_webd_process_stats() -> Option<(usize, u64)> {
    daemon_process_stats("whatsapp_webd")
}

pub(crate) fn wechatd_process_stats() -> Option<(usize, u64)> {
    daemon_process_stats("wechatd")
}

pub(crate) fn feishud_process_stats() -> Option<(usize, u64)> {
    daemon_process_stats("feishud")
}

pub(crate) fn larkd_process_stats() -> Option<(usize, u64)> {
    daemon_process_stats("larkd")
}

pub(crate) fn daemon_process_pids_by_name(process_name: &str) -> Option<Vec<u32>> {
    Some(collect_matching_pids(
        &process_snapshots().ok()?,
        process_name,
        std::process::id(),
    ))
}

fn daemon_process_stats(process_name: &str) -> Option<(usize, u64)> {
    DaemonProcessSnapshot::capture().stats(process_name)
}

#[derive(Debug, Clone)]
struct ProcessSnapshot {
    pid: u32,
    rss_bytes: Option<u64>,
    comm: String,
    args: String,
}

fn process_snapshots() -> anyhow::Result<Vec<ProcessSnapshot>> {
    process_snapshots_impl()
}

#[cfg(target_os = "linux")]
fn process_snapshots_impl() -> anyhow::Result<Vec<ProcessSnapshot>> {
    process_snapshots_from_linux_proc()
}

#[cfg(not(target_os = "linux"))]
fn process_snapshots_impl() -> anyhow::Result<Vec<ProcessSnapshot>> {
    process_snapshots_from_ps()
}

// The dashboard displays RSS only for itself and the channel services.
// Discard unrelated command lines before reading the much larger status file.
#[cfg(target_os = "linux")]
fn linux_dashboard_processes(root: &std::path::Path) -> anyhow::Result<Vec<ProcessSnapshot>> {
    use std::io::Read;

    const SERVICES: [&str; 8] = [
        "telegramd",
        "channel-gateway",
        "whatsappd",
        "whatsapp_webd",
        "webd",
        "wechatd",
        "feishud",
        "larkd",
    ];
    let mut processes = Vec::new();
    let mut bytes = Vec::with_capacity(4096);
    let mut comm = String::with_capacity(64);
    for entry in std::fs::read_dir(root)?.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let mut path = entry.path();
        path.push("comm");
        comm.clear();
        let mut status = None;
        if std::fs::File::open(&path)
            .and_then(|mut file| file.read_to_string(&mut comm))
            .is_err()
        {
            path.set_file_name("status");
            status = std::fs::read_to_string(&path).ok();
            comm.clear();
            comm.push_str(
                status
                    .as_deref()
                    .and_then(linux_status_name)
                    .unwrap_or_default(),
            );
        }
        path.set_file_name("cmdline");
        bytes.clear();
        let args =
            match std::fs::File::open(&path).and_then(|mut file| file.read_to_end(&mut bytes)) {
                Ok(_) => linux_cmdline(&bytes),
                Err(_) => String::new(),
            };
        let mut process = ProcessSnapshot {
            pid,
            comm: comm.trim().to_owned(),
            args,
            rss_bytes: None,
        };
        if pid != std::process::id()
            && !SERVICES
                .iter()
                .any(|name| process_name_matches(&process, name))
        {
            continue;
        }
        path.set_file_name("status");
        process.rss_bytes = status
            .or_else(|| std::fs::read_to_string(&path).ok())
            .as_deref()
            .and_then(linux_status_rss);
        processes.push(process);
    }
    Ok(processes)
}

#[cfg(target_os = "linux")]
fn process_snapshots_from_linux_proc() -> anyhow::Result<Vec<ProcessSnapshot>> {
    let entries = std::fs::read_dir("/proc")?;
    let mut processes = Vec::new();

    for entry in entries.flatten() {
        let name = entry.file_name();
        let pid = name.to_string_lossy();
        if !pid.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let pid_num = match pid.parse::<u32>() {
            Ok(value) => value,
            Err(_) => continue,
        };

        // Linux exposes the task name and RSS in the same status file.
        // Fall back to comm for escaped names and inaccessible status records.
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok();
        let comm = status.as_deref().and_then(linux_status_name)
            .map(str::to_owned)
            .unwrap_or_else(|| std::fs::read_to_string(format!("/proc/{pid}/comm"))
                .unwrap_or_default().trim().to_owned());
        let args = read_linux_cmdline(&pid);
        let rss_bytes = status.as_deref().and_then(linux_status_rss);
        processes.push(ProcessSnapshot {
            pid: pid_num,
            rss_bytes,
            comm,
            args,
        });
    }

    Ok(processes)
}

#[cfg(not(target_os = "linux"))]
fn process_snapshots_from_ps() -> anyhow::Result<Vec<ProcessSnapshot>> {
    let output = StdCommand::new("ps")
        .args(["-axo", "pid=,rss=,comm=,args="])
        .output()?;
    if !output.status.success() {
        anyhow::bail!("ps command failed with status {}", output.status);
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut processes = Vec::new();
    for line in stdout.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(pid_raw) = parts.next() else {
            continue;
        };
        let Some(rss_kb_raw) = parts.next() else {
            continue;
        };
        let Some(comm_raw) = parts.next() else {
            continue;
        };
        let pid = match pid_raw.parse::<u32>() {
            Ok(value) => value,
            Err(_) => continue,
        };
        let rss_bytes = rss_kb_raw
            .parse::<u64>()
            .ok()
            .map(|kb| kb.saturating_mul(1024));
        let args = parts.collect::<Vec<_>>().join(" ");
        processes.push(ProcessSnapshot {
            pid,
            rss_bytes,
            comm: process_basename(comm_raw).to_owned(),
            args,
        });
    }
    Ok(processes)
}

#[cfg(target_os = "linux")]
fn read_linux_cmdline(pid: &str) -> String {
    let cmdline_path = format!("/proc/{pid}/cmdline");
    let Ok(bytes) = std::fs::read(&cmdline_path) else {
        return String::new();
    };
    linux_cmdline(&bytes)
}

#[cfg(target_os = "linux")]
fn linux_cmdline(bytes: &[u8]) -> String {
    let mut args = String::with_capacity(bytes.len());
    for part in bytes.split(|&b| b == 0).filter(|p| !p.is_empty()) {
        if !args.is_empty() {
            args.push(' ');
        }
        args.push_str(&String::from_utf8_lossy(part));
    }
    args
}

#[cfg(target_os = "linux")]
fn current_rss_bytes_from_status_path(status_path: &str) -> Option<u64> {
    linux_status_rss(&std::fs::read_to_string(status_path).ok()?)
}

#[cfg(target_os = "linux")]
fn linux_status_name(status: &str) -> Option<&str> {
    let name = status.lines().next()?.strip_prefix("Name:")?.trim();
    (!name.is_empty() && !name.contains('\\')).then_some(name)
}

#[cfg(target_os = "linux")]
fn linux_status_rss(status: &str) -> Option<u64> {
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok())?;
            return Some(kb.saturating_mul(1024));
        }
    }
    None
}

fn process_basename(raw: &str) -> &str {
    raw.trim()
        .trim_matches('"')
        .rsplit('/')
        .next()
        .unwrap_or(raw.trim())
        .trim()
}

fn process_name_matches(proc: &ProcessSnapshot, process_name: &str) -> bool {
    if proc.comm == process_name {
        return true;
    }

    let args = proc.args.trim();
    if args.is_empty() || !args.contains(process_name) {
        return false;
    }

    if args
        .split_whitespace()
        .any(|part| process_basename(part) == process_name)
    {
        return true;
    }

    let cargo_pattern = format!("-p {process_name}");
    args.contains(&cargo_pattern)
        || args.contains(&format!("cargo run -p {process_name}"))
        || args.contains(&format!("cargo run --package {process_name}"))
}

fn collect_matching_pids(
    processes: &[ProcessSnapshot],
    process_name: &str,
    self_pid: u32,
) -> Vec<u32> {
    processes
        .iter()
        .filter(|proc| proc.pid != self_pid && process_name_matches(proc, process_name))
        .map(|proc| proc.pid)
        .collect()
}

#[cfg(test)]
#[path = "system_health_tests.rs"]
mod tests;
pub(crate) fn oldest_running_task_age_seconds(state: &AppState) -> anyhow::Result<u64> {
    oldest_running_task_age_seconds_scoped(state, None)
}

pub(crate) fn active_running_task_count(state: &AppState) -> anyhow::Result<usize> {
    active_running_task_count_scoped(state, None)
}

pub(crate) fn active_running_task_count_for_user(
    state: &AppState,
    user_id: i64,
) -> anyhow::Result<usize> {
    active_running_task_count_scoped(state, Some(user_id))
}

pub(crate) fn oldest_running_task_age_seconds_for_user(
    state: &AppState,
    user_id: i64,
) -> anyhow::Result<u64> {
    oldest_running_task_age_seconds_scoped(state, Some(user_id))
}

fn active_running_task_count_scoped(
    state: &AppState,
    user_id: Option<i64>,
) -> anyhow::Result<usize> {
    let db = state
        .core
        .db
        .get()
        .map_err(|e| anyhow::anyhow!("db pool: {e}"))?;
    let now = crate::now_ts_u64() as i64;

    let count: i64 = db.query_row(
        "SELECT COUNT(*)
         FROM tasks
         WHERE status = 'running'
           AND COALESCE(lease_owner, '') <> ''
           AND lease_expires_at >= ?1
           AND (?2 IS NULL OR user_id = ?2)",
        rusqlite::params![now, user_id],
        |row| row.get(0),
    )?;
    Ok(count.max(0) as usize)
}

fn oldest_running_task_age_seconds_scoped(
    state: &AppState,
    user_id: Option<i64>,
) -> anyhow::Result<u64> {
    let db = state
        .core
        .db
        .get()
        .map_err(|e| anyhow::anyhow!("db pool: {e}"))?;

    let now = crate::now_ts_u64() as i64;
    let min_created_at: Option<i64> = db
        .query_row(
            "SELECT MIN(CAST(created_at AS INTEGER))
             FROM tasks
             WHERE status = 'running'
               AND COALESCE(lease_owner, '') <> ''
               AND lease_expires_at >= ?1
               AND (?2 IS NULL OR user_id = ?2)",
            rusqlite::params![now, user_id],
            |row| row.get(0),
        )
        .optional()?;

    if let Some(created_ts) = min_created_at {
        let age = now.saturating_sub(created_ts).max(0) as u64;
        Ok(age)
    } else {
        Ok(0)
    }
}
