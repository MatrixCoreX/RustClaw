use super::{AppState, ClaimedTask};

// HTTP submission can wake the worker before its first input has been bound.
// A notification is a hint, never permission to advance the revision. Always
// reload the authoritative inputs and keep the terminal compare-and-set.
pub(super) async fn await_initial_binding(state: &AppState, task: &ClaimedTask) {
    let mut rx = state
        .metrics
        .conversation_input_event_notifier
        .subscribe(crate::conversation_input_event_transport::GLOBAL_CONVERSATION_EVENT_KEY);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(200);
    for _ in 0..4 {
        match crate::repo::conversation_inputs::conversation_execution_snapshot_for_task(
            &state.core.db,
            &task.task_id,
        ) {
            Ok(None) => {}
            _ => return,
        }
        if !matches!(
            tokio::time::timeout_at(deadline, rx.recv()).await,
            Ok(Ok(_))
        ) {
            return;
        }
    }
}
