use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use claw_core::types::WorkerSupervisionHealth;

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) struct WorkerMonitor {
    pub(crate) name: String,
    pub(crate) alive: AtomicBool,
    pub(crate) stalled: AtomicBool,
    pub(crate) restarts: AtomicU64,
    pub(crate) blocking_operations: AtomicUsize,
    pub(crate) last_error_code: Mutex<Option<String>>,
    failures: Mutex<FailureHistory>,
    last_pulse: Mutex<Instant>,
    last_success: Mutex<Option<Instant>>,
    tick_started: Mutex<Instant>,
    task: Mutex<Option<(String, Instant)>>,
}

#[derive(Default, Clone, Copy)]
struct FailureHistory {
    total: u64,
    consecutive: u64,
    last: Option<Instant>,
}

impl WorkerMonitor {
    pub(crate) fn new() -> Arc<Self> {
        Self::named("foreground".into())
    }

    pub(crate) fn named(name: String) -> Arc<Self> {
        Arc::new(Self {
            name,
            alive: AtomicBool::new(false),
            stalled: AtomicBool::new(false),
            restarts: AtomicU64::new(0),
            blocking_operations: AtomicUsize::new(0),
            last_error_code: Mutex::new(None),
            failures: Mutex::new(FailureHistory::default()),
            last_pulse: Mutex::new(Instant::now()),
            last_success: Mutex::new(None),
            tick_started: Mutex::new(Instant::now()),
            task: Mutex::new(None),
        })
    }

    pub(crate) fn pulse(&self) {
        *locked(&self.last_pulse) = Instant::now();
        self.alive.store(true, Ordering::Release);
    }

    pub(crate) fn begin_tick(&self) {
        *locked(&self.task) = None;
        *locked(&self.tick_started) = Instant::now();
        self.stalled.store(false, Ordering::Release);
        self.pulse();
    }

    pub(crate) fn execution_heartbeat(&self) {
        *locked(&self.tick_started) = Instant::now();
    }

    pub(crate) fn record_failure(&self, code: &str) {
        let mut history = locked(&self.failures);
        history.total = history.total.saturating_add(1);
        history.consecutive = history.consecutive.saturating_add(1);
        history.last = Some(Instant::now());
        *locked(&self.last_error_code) = Some(code.to_owned());
    }

    pub(crate) fn record_success(&self) {
        locked(&self.failures).consecutive = 0;
        *locked(&self.last_success) = Some(Instant::now());
        *locked(&self.last_error_code) = None;
    }

    pub(crate) fn attach_task(&self, task_id: &str) {
        *locked(&self.task) = Some((task_id.to_owned(), Instant::now()));
    }

    pub(crate) fn task_heartbeat(&self, task_id: &str) {
        if let Some((active, heartbeat)) = locked(&self.task).as_mut() {
            if active == task_id {
                *heartbeat = Instant::now();
            }
        }
    }

    pub(crate) fn detach_task(&self, task_id: &str) {
        let mut task = locked(&self.task);
        if task.as_ref().is_some_and(|(active, _)| active == task_id) {
            *task = None;
        }
    }

    pub(crate) fn heartbeat_age(&self) -> Duration {
        locked(&self.last_pulse).elapsed()
    }

    pub(crate) fn is_stalled(&self, task_grace: Duration, tick_grace: Duration) -> bool {
        match locked(&self.task).as_ref() {
            Some((_, heartbeat)) => heartbeat.elapsed() > task_grace,
            None => locked(&self.tick_started).elapsed() > tick_grace,
        }
    }
}

#[derive(Default)]
pub(crate) struct WorkerSupervision {
    pub(crate) saved_workflow_wakeup: tokio::sync::Notify,
    pub(crate) task_claims: Mutex<HashMap<String, i64>>,
    configured: AtomicUsize,
    workers: Mutex<Vec<Arc<WorkerMonitor>>>,
    recovery: Mutex<Option<Arc<WorkerMonitor>>>,
    background: Mutex<std::collections::BTreeMap<String, Arc<WorkerMonitor>>>,
    storage: Mutex<Option<claw_core::operations_health::StoragePressureHealth>>,
    pub(crate) recovery_in_flight: AtomicBool,
    last_recovery_success: Mutex<Option<Instant>>,
    recovery_last_error: Mutex<Option<String>>,
}

impl WorkerSupervision {
    pub(crate) fn register_background(&self, name: String) -> Arc<WorkerMonitor> {
        let monitor = WorkerMonitor::named(name.clone());
        locked(&self.background).insert(name, monitor.clone());
        monitor
    }

    pub(crate) fn storage_snapshot(
        &self,
    ) -> Option<claw_core::operations_health::StoragePressureHealth> {
        locked(&self.storage).clone()
    }

    pub(crate) fn observe_storage(
        &self,
        snapshot: claw_core::operations_health::StoragePressureHealth,
    ) {
        let mut current = locked(&self.storage);
        if current.as_ref().map(|v| &v.state) != Some(&snapshot.state) {
            if snapshot.state == "normal" {
                tracing::info!(
                    event = "storage_pressure_changed",
                    write_admission = true,
                    "storage_pressure_normal"
                );
            } else {
                tracing::warn!(
                    event = "storage_pressure_changed",
                    state = snapshot.state,
                    write_admission = snapshot.write_admission,
                    "storage_pressure_changed"
                );
            }
        }
        *current = Some(snapshot);
    }

    pub(crate) fn configure(&self, workers: Vec<Arc<WorkerMonitor>>, recovery: Arc<WorkerMonitor>) {
        self.configured.store(workers.len(), Ordering::Release);
        *locked(&self.workers) = workers;
        *locked(&self.recovery) = Some(recovery);
    }

    pub(crate) fn recovery_finished(&self, success: bool) {
        if success {
            *locked(&self.last_recovery_success) = Some(Instant::now());
            *locked(&self.recovery_last_error) = None;
        } else {
            *locked(&self.recovery_last_error) = Some("stale_task_recovery_failed".into());
        }
    }

    pub(crate) fn snapshot(
        &self,
        pulse_grace: Duration,
        recovery_grace: Duration,
    ) -> WorkerSupervisionHealth {
        let workers = locked(&self.workers);
        let configured = self.configured.load(Ordering::Acquire);
        let live = |monitor: &WorkerMonitor| {
            monitor.alive.load(Ordering::Acquire)
                && !monitor.stalled.load(Ordering::Acquire)
                && monitor.heartbeat_age() <= pulse_grace
        };
        let live_workers = workers.iter().filter(|worker| live(worker)).count();
        let stalled_workers = workers
            .iter()
            .filter(|worker| {
                worker.stalled.load(Ordering::Acquire)
                    || (worker.alive.load(Ordering::Acquire)
                        && worker.heartbeat_age() > pulse_grace)
            })
            .count();
        let recovery = locked(&self.recovery);
        let recovery_alive = recovery.as_ref().is_some_and(|worker| live(worker));
        let success_age = locked(&self.last_recovery_success)
            .as_ref()
            .map(Instant::elapsed);
        let last_error = locked(&self.recovery_last_error).clone();
        let background_workers = locked(&self.background)
            .iter()
            .map(|(name, monitor)| {
                let failures = *locked(&monitor.failures);
                claw_core::operations_health::BackgroundWorkerHealth {
                    name: name.clone(),
                    alive: live(monitor),
                    stalled: monitor.stalled.load(Ordering::Acquire),
                    restart_count: monitor.restarts.load(Ordering::Acquire),
                    heartbeat_age_seconds: monitor.heartbeat_age().as_secs(),
                    last_success_age_seconds: locked(&monitor.last_success)
                        .as_ref()
                        .map(|time| time.elapsed().as_secs()),
                    in_flight_blocking_operations: monitor
                        .blocking_operations
                        .load(Ordering::Acquire),
                    last_error_code: locked(&monitor.last_error_code).clone(),
                    consecutive_failures: failures.consecutive,
                    failure_count: failures.total,
                    last_failure_age_seconds: failures.last.map(|time| time.elapsed().as_secs()),
                }
            })
            .collect::<Vec<_>>();
        let state = if configured == 0 {
            "starting"
        } else if background_workers.iter().any(|worker| worker.stalled)
            || stalled_workers > 0
            || recovery
                .as_ref()
                .is_some_and(|worker| worker.stalled.load(Ordering::Acquire))
        {
            "stalled"
        } else if background_workers
            .iter()
            .any(|worker| !worker.alive || worker.last_error_code.is_some())
            || live_workers < configured
            || !recovery_alive
            || last_error.is_some()
            || success_age.is_none_or(|age| age > recovery_grace)
        {
            "degraded"
        } else {
            "running"
        };
        WorkerSupervisionHealth {
            background_workers,
            state: state.into(),
            configured_workers: configured,
            live_workers,
            stalled_workers,
            restart_count: workers
                .iter()
                .map(|worker| worker.restarts.load(Ordering::Acquire))
                .sum::<u64>()
                + recovery
                    .as_ref()
                    .map_or(0, |worker| worker.restarts.load(Ordering::Acquire)),
            last_worker_heartbeat_age_seconds: workers
                .iter()
                .map(|worker| worker.heartbeat_age().as_secs())
                .max(),
            recovery_alive,
            last_recovery_heartbeat_age_seconds: recovery
                .as_ref()
                .map(|worker| worker.heartbeat_age().as_secs()),
            last_recovery_success_age_seconds: success_age.map(|age| age.as_secs()),
            recovery_last_error_code: last_error,
        }
    }
}

#[cfg(test)]
#[path = "worker_health_tests.rs"]
mod tests;
