use super::StoragePressureHealth;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Mutex,
};

#[derive(Default)]
struct History {
    total: u64,
    warning: u64,
    critical: u64,
    points: VecDeque<(u64, u64)>,
}
static HISTORY: Mutex<BTreeMap<String, History>> = Mutex::new(BTreeMap::new());

impl History {
    fn sample(&mut self, ts: u64, free: u64, total: u64) {
        if self.total != total
            || self
                .points
                .back()
                .is_some_and(|(t, _)| ts < *t || ts - *t > 180)
        {
            self.points.clear();
        }
        self.total = total;
        if self.points.back().is_some_and(|(t, _)| ts - *t < 60) {
            return;
        }
        self.points.push_back((ts, free));
        while self.points.front().is_some_and(|(t, _)| ts - *t > 86400) {
            self.points.pop_front();
        }
    }
    // Median across three consecutive windows ignores a single large download.
    fn rate(&self) -> Option<u64> {
        let end = self.points.len().checked_sub(1)?;
        if self.points[end].0 - self.points[0].0 < 1800 {
            return None;
        }
        let mut rates = [0u64; 3];
        for (i, r) in rates.iter_mut().enumerate() {
            let (a, x) = self.points[i * end / 3];
            let (b, y) = self.points[(i + 1) * end / 3];
            *r = x.saturating_sub(y).saturating_mul(3600) / (b - a);
        }
        rates.sort_unstable();
        Some(rates[1])
    }
    fn summary(&self, role: &str, now: u64) -> Option<Value> {
        let (ts, free) = *self.points.back()?;
        if now.saturating_sub(ts) > 180 {
            return None;
        }
        let rate = self.rate();
        let eta = |floor: u64| {
            if free <= floor {
                Some(0)
            } else {
                rate.filter(|r| *r >= 1024 * 1024)
                    .map(|r| (free - floor).saturating_mul(3600).div_ceil(r))
            }
        };
        Some(
            json!({"role":role,"free":free,"sampled_at":ts,"bytes_per_hour":rate,
            "warning_seconds":eta(self.warning),"critical_seconds":eta(self.critical),
            "writable_headroom":free.saturating_sub(self.critical),
            "warning_shortfall":self.warning.saturating_sub(free)}),
        )
    }
}
pub(super) fn observe(snapshot: &StoragePressureHealth) {
    let mut h = HISTORY.lock().unwrap_or_else(|e| e.into_inner());
    h.retain(|k, _| snapshot.volumes.iter().any(|v| v.role == *k));
    for v in &snapshot.volumes {
        let (Some(free), Some(total)) = (v.available_bytes, v.total_bytes) else {
            h.remove(&v.role);
            continue;
        };
        let series = h.entry(v.role.clone()).or_default();
        series.warning = v.warning_reserve_bytes;
        series.critical = v.critical_reserve_bytes;
        series.sample(snapshot.sampled_at_ts, free, total);
    }
}

pub(crate) fn snapshot() -> Vec<Value> {
    let now = crate::now_ts_u64();
    HISTORY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter_map(|(k, h)| h.summary(k, now))
        .collect()
}

pub(crate) fn approaching_reserve() -> bool {
    let now = crate::now_ts_u64();
    HISTORY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|(role, h)| {
            matches!(role.as_str(), "database" | "audit_database" | "workspace")
                && h.points.back().is_some_and(|&(ts, free)| {
                    now.saturating_sub(ts) <= 180
                        && free > h.critical
                        && (free <= h.warning
                            || h.rate().is_some_and(|r| {
                                r >= 1024 * 1024 && free - h.warning <= r.saturating_mul(6)
                            }))
                })
        })
}
#[cfg(test)]
#[path = "storage_trend_tests.rs"]
mod tests;
