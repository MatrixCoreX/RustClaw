//! Run one input per fresh test process to avoid retaining a previous RSS peak.
//! Only the optional, single-threaded benchmark binary counts allocations.
use super::*;
use claw_core::capability_result::CapabilityResultEnvelope;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

struct MeasuredSystem;
#[global_allocator]
static ALLOC: MeasuredSystem = MeasuredSystem;
static BYTES: AtomicUsize = AtomicUsize::new(0);

// SAFETY: forward each original pointer and layout unchanged to System.
// Bookkeeping neither allocates nor touches the caller's memory.
unsafe impl GlobalAlloc for MeasuredSystem {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        ptr
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let ptr = unsafe { System.realloc(ptr, layout, size) };
        if !ptr.is_null() {
            BYTES.fetch_add(size, Ordering::Relaxed);
        }
        ptr
    }
}

fn rss_hwm_kib() -> Option<usize> {
    std::fs::read_to_string("/proc/self/status")
        .ok()?
        .lines()
        .find_map(|line| {
            line.strip_prefix("VmHWM:")?
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
}

fn snapshot(state: &LoopState) -> LoopState {
    state.clone()
}

#[tokio::test(flavor = "current_thread")]
async fn measure_isolated_read_state_forks() {
    let shared = std::env::var("APP_TEST_LAYOUT").as_deref() == Ok("shared");
    let size = std::env::var("APP_TEST_HISTORY")
        .unwrap_or_else(|_| "4".into())
        .parse::<usize>()
        .unwrap();
    let permits = std::env::var("APP_TEST_PERMITS")
        .unwrap_or_else(|_| "1".into())
        .parse::<usize>()
        .unwrap();
    assert!([4, 512].contains(&size) && [1, 2, 4].contains(&permits));
    let gate = tokio::sync::Semaphore::new(permits);
    let width = bounded_parallel_read_width(4, gate.available_permits());
    let barrier = tokio::sync::Barrier::new(width);
    let mut target = LoopState::new();
    for idx in 0..size {
        let text = format!("{idx}:{}", "x".repeat(4096));
        target.capability_results.push(CapabilityResultEnvelope::ok(
            "batch.read",
            None,
            serde_json::json!({"index":idx,"output":text}),
        ));
        target.history_compact.push(text.clone());
        target.subtask_results.push(text.clone());
        target
            .executed_step_results
            .push(step(&idx.to_string(), &text));
        target
            .task_observations
            .push(serde_json::json!({"index":idx,"observed":text}));
    }
    let mut elapsed = Vec::new();
    let mut allocations = Vec::new();
    let mut per_baseline = Vec::new();
    let mut per_child = Vec::new();
    let mut per_merge = Vec::new();
    for _ in 0..7 {
        let mut dest = snapshot(&target);
        let before = BYTES.load(Ordering::Relaxed);
        let start = Instant::now();
        let baseline = if shared {
            dest.read_baseline()
        } else {
            snapshot(&dest)
        };
        let baseline_bytes = BYTES.load(Ordering::Relaxed) - before;
        let mut child_bytes = 0;
        let mut merge_bytes = 0;
        for first in (0..4).step_by(width) {
            let mut pending = Vec::new();
            for idx in first..first + width {
                let mark = BYTES.load(Ordering::Relaxed);
                let mut child = snapshot(&baseline);
                child_bytes += BYTES.load(Ordering::Relaxed) - mark;
                let gate = &gate;
                let barrier = &barrier;
                pending.push(async move {
                    let permit = gate.acquire().await.unwrap();
                    barrier.wait().await;
                    assert_eq!(child.history_compact.len(), size);
                    assert_eq!(child.executed_step_results.len(), size);
                    child.history_compact.push(idx.to_string());
                    let body = "r".repeat(64 * 1024);
                    child.subtask_results.push(body.clone());
                    child.capability_results.push(CapabilityResultEnvelope::ok(
                        "batch.read",
                        None,
                        serde_json::json!({"index":idx,"output":body}),
                    ));
                    assert_eq!(child.capability_results.last().unwrap().data["index"], idx);
                    child.output_vars.insert(idx.to_string(), body.clone());
                    child.last_output = Some(body.clone());
                    child
                        .executed_step_results
                        .push(step(&idx.to_string(), &body));
                    child
                        .task_observations
                        .push(serde_json::json!({"index":idx,"observed":body}));
                    child.tool_calls_total += 1;
                    drop(permit);
                    child
                });
            }
            for child in join_all(pending).await {
                let mark = BYTES.load(Ordering::Relaxed);
                merge_child_read_state(&mut dest, &baseline, child);
                merge_bytes += BYTES.load(Ordering::Relaxed) - mark;
            }
        }
        assert_eq!(baseline.history_compact.len(), size);
        drop(baseline);
        if shared {
            dest.complete_read_batch();
        }
        let elapsed_us = start.elapsed().as_micros();
        allocations.push(BYTES.load(Ordering::Relaxed) - before);
        elapsed.push(elapsed_us);
        per_baseline.push(baseline_bytes);
        per_child.push(child_bytes);
        per_merge.push(merge_bytes);
        assert_eq!(dest.capability_results.len(), size + 4);
        for idx in 0..4 {
            let result = &dest.capability_results[size + idx];
            assert_eq!(result.data["index"], idx);
            assert_eq!(result.data["output"].as_str().unwrap().len(), 64 * 1024);
        }
        assert_eq!(gate.available_permits(), permits);
        assert_eq!(dest.tool_calls_total, 4);
        assert_eq!(dest.executed_step_results.len(), size + 4);
        assert_eq!(&dest.history_compact[size..], ["0", "1", "2", "3"]);
        assert_eq!(dest.task_observations.len(), size + 4);
    }
    println!(
        "FORK_SAMPLE {}",
        serde_json::json!({"shared":shared,"history":size,"permits":permits,"width":width,
        "rss_hwm_kib":rss_hwm_kib(),"bytes":allocations,"baseline_bytes":per_baseline,
        "child_bytes":per_child,"merge_bytes":per_merge,"elapsed_us":elapsed})
    );
}

#[test]
fn measure_checkpoint_refresh_allocations() {
    let mut runtime = LoopState::new();
    let text = "item".repeat(1024);
    for idx in 0..160 {
        runtime
            .executed_step_results
            .push(step(&idx.to_string(), &text));
        runtime.history_compact.push(text.clone());
        runtime
            .task_observations
            .push(serde_json::json!({"value":text,"index":idx}));
    }
    for bound in [false, true] {
        if bound {
            runtime.task_checkpoint = Some(serde_json::json!({"boundary_context":{}}));
        }
        let before = BYTES.load(Ordering::Relaxed);
        crate::agent_engine::support::refresh_agent_loop_checkpoint_snapshot(&mut runtime);
        let bytes = BYTES.load(Ordering::Relaxed) - before;
        if let Some(checkpoint) = &runtime.task_checkpoint {
            let saved = &checkpoint["boundary_context"]["agent_loop_resume_state"];
            assert_eq!(
                saved["executed_step_results"].as_array().unwrap().len(),
                128
            );
            assert_eq!(saved["task_observations"][0]["index"], 32);
            assert_eq!(saved["task_observations"][127]["index"], 159);
        }
        assert_eq!(runtime.task_checkpoint.is_some(), bound);
        println!(
            "CHECKPOINT_SAMPLE {}",
            serde_json::json!({"bound":bound,"bytes":bytes})
        );
    }
}
