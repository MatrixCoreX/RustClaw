//! Host-wide free-space admission, separate from skill storage quotas.
use claw_core::operations_health::{StoragePressureHealth, StorageVolumeHealth};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const GIB: u64 = 1024 * 1024 * 1024;

pub(super) fn volume(
    role: &str,
    available: Option<u64>,
    total: Option<u64>,
) -> StorageVolumeHealth {
    let capacity = total.unwrap_or(0);
    let warning = (capacity / 100 * 3).max(2 * GIB);
    let critical = (capacity / 100).max(GIB / 2);
    let (warning, critical) = if role == "temporary" {
        // A dedicated tmpfs can be smaller than the absolute disk reserve.
        (warning.min(capacity / 4), critical.min(capacity / 10))
    } else {
        (warning, critical)
    };
    let state = match (available, total) {
        (Some(free), Some(total)) if total > 0 => {
            if free <= critical {
                "critical"
            } else if free <= warning {
                "warning"
            } else {
                "normal"
            }
        }
        _ => "unavailable",
    };
    StorageVolumeHealth {
        role: role.into(),
        state: state.into(),
        available_bytes: available,
        total_bytes: total,
        warning_reserve_bytes: warning,
        critical_reserve_bytes: critical,
        error_code: (state == "unavailable").then(|| "storage_probe_failed".into()),
    }
}

fn sample(role: &str, path: &Path) -> StorageVolumeHealth {
    volume(
        role,
        fs2::available_space(path).ok(),
        fs2::total_space(path).ok(),
    )
}

fn sample_temporary(path: &Path) -> StorageVolumeHealth {
    let status = sample("temporary", path);
    if matches!(status.state.as_str(), "unavailable" | "critical") {
        return status;
    }
    // Filesystem-wide free space does not account for the service user's quota.
    let probe = tempfile::tempfile_in(path).and_then(|mut file| {
        file.write_all(&[0; 4096])?;
        file.sync_data()
    });
    apply_temporary_probe(status, probe)
}

fn apply_temporary_probe(
    mut status: StorageVolumeHealth,
    probe: io::Result<()>,
) -> StorageVolumeHealth {
    if let Err(error) = probe {
        let (state, code) = match error.kind() {
            io::ErrorKind::QuotaExceeded => ("critical", "storage_quota_exceeded"),
            io::ErrorKind::StorageFull => ("critical", "storage_space_exhausted"),
            _ => ("unavailable", "storage_probe_failed"),
        };
        status.state = state.into();
        status.available_bytes = (state == "critical").then_some(0);
        status.error_code = Some(code.into());
    }
    status
}

// SQLite pool destinations are fixed for the lifetime of CoreServices.
// Resolve the real files once at startup. A saturated pool must never turn
// a filesystem probe into a connection wait or a false low-space alarm.
pub(crate) fn database_volumes(
    primary: &crate::db_init::DbPool,
    audit: &crate::db_init::DbPool,
) -> anyhow::Result<std::sync::Arc<[Option<PathBuf>; 2]>> {
    fn directory(pool: &crate::db_init::DbPool) -> anyhow::Result<Option<PathBuf>> {
        let db = pool.get()?;
        Ok(db.path().filter(|name| !name.is_empty()).map(|name| {
            Path::new(name)
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."))
                .to_path_buf()
        }))
    }
    Ok(std::sync::Arc::new([
        directory(primary)?,
        directory(audit)?,
    ]))
}

pub(crate) fn collect(state: &crate::AppState) -> StoragePressureHealth {
    let mut volumes = vec![
        // Protect the system filesystem even when TMPDIR and data live on another volume.
        sample("system", Path::new(std::path::MAIN_SEPARATOR_STR)),
        sample("workspace", &state.skill_rt.workspace_root),
        sample_temporary(&std::env::temp_dir()),
    ];
    // Only paths are retained. Always read current space and quota state.
    for (role, directory) in ["database", "audit_database"]
        .into_iter()
        .zip(state.core.database_volumes.iter())
    {
        if let Some(path) = directory {
            volumes.push(sample(role, path));
        }
    }
    let status = if volumes.iter().any(|v| v.state == "critical") {
        "critical"
    } else if volumes.iter().any(|v| v.state == "unavailable") {
        "unavailable"
    } else if volumes.iter().any(|v| v.state == "warning") {
        "warning"
    } else {
        "normal"
    };
    StoragePressureHealth {
        state: status.into(),
        write_admission: matches!(status, "normal" | "warning"),
        sampled_at_ts: crate::now_ts_u64(),
        volumes,
    }
}

pub(crate) fn refresh(state: &crate::AppState) -> StoragePressureHealth {
    let snapshot = collect(state);
    trend::observe(&snapshot);
    state.worker.supervision.observe_storage(snapshot.clone());
    snapshot
}

pub(crate) async fn admit_write(state: &crate::AppState) -> anyhow::Result<StoragePressureHealth> {
    let state = state.clone();
    Ok(tokio::task::spawn_blocking(move || refresh(&state)).await?)
}

pub(crate) async fn background_write_admitted(state: &crate::AppState) -> bool {
    let snapshot = match state.worker.supervision.storage_snapshot() {
        Some(snapshot) if crate::now_ts_u64().saturating_sub(snapshot.sampled_at_ts) <= 30 => {
            Some(snapshot)
        }
        _ => admit_write(state).await.ok(),
    };
    snapshot.is_some_and(|snapshot| snapshot.write_admission)
}

#[path = "storage_trend.rs"]
pub(crate) mod trend;

#[cfg(test)]
#[path = "storage_pressure_tests.rs"]
mod tests;

/// Observe the memory domain before automatic jobs start, without retention.
pub(crate) fn refresh_memory_pressure_before_workers(state: &crate::AppState) {
    // Recount only memory-owned payload, recovering obsolete whole-database pressure
    // before reconciling or starting automatic memory jobs. This performs no retention.
    match state
        .core
        .db
        .get()
        .map_err(anyhow::Error::from)
        .and_then(|db| {
            crate::memory::retention::refresh_storage_pressure(
                &db,
                &state.policy.memory,
                crate::now_ts_u64() as i64,
            )
        }) {
        Ok((observed_bytes, pressure_state)) => tracing::info!(
            observed_bytes,
            pressure_state,
            "memory_storage_pressure_recounted"
        ),
        Err(error) => tracing::warn!(%error, "memory_storage_pressure_recount_failed"),
    }
}
