//! Retry a single atomic cleanup operation, never an entire tick or an external side effect.
use std::time::{Duration, Instant};

use super::super::worker_supervision::tick_error_detail;

pub(super) fn write<T>(
    stage: &'static str,
    mut attempt: impl FnMut() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let started = Instant::now();
    let mut delays = [20, 60, 120].into_iter().map(Duration::from_millis);
    loop {
        let error = match attempt() {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        let detail = tick_error_detail(&error);
        // A normal busy timeout already waited for the other writer. Only
        // back off for short failures such as a conflicting WAL snapshot.
        let delay = delays.next().filter(|delay| {
            matches!(
                detail.error_code,
                "background_database_busy" | "background_database_locked"
            ) && started.elapsed() + *delay <= Duration::from_millis(250)
        });
        let Some(delay) = delay else {
            return Err(error.context(stage));
        };
        tracing::debug!(
            stage,
            code = detail.error_code,
            delay_ms = delay.as_millis() as u64,
            "maintenance_write_retry"
        );
        std::thread::sleep(delay);
    }
}

pub(super) fn execute(
    db: &rusqlite::Connection,
    stage: &'static str,
    sql: &str,
    bindings: &[&dyn rusqlite::ToSql],
) -> anyhow::Result<usize> {
    write(stage, || Ok(db.execute(sql, bindings)?))
}

#[cfg(test)]
#[path = "maintenance_write_tests.rs"]
mod tests;
