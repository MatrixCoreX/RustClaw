use super::*;

/// Verify the exact host-rendered transcript and all its delivery references against
/// the current task's actual published manifests.
pub(super) fn verify_exact_transcript_delivery(
    state: &AppState,
    task: &ClaimedTask,
    contract: &AnswerContract,
    journal: &crate::task_journal::TaskJournal,
    candidate: &str,
) -> bool {
    if contract.output_contract.response_shape != crate::OutputResponseShape::Free
        || contract.output_contract.requires_content_evidence
    {
        return false;
    }
    let Some((artifact, expected)) = crate::agent_engine::expected_unreviewed_transcript_delivery(
        state,
        &task.task_id,
        &journal.capability_results,
    ) else {
        return false;
    };
    if candidate.trim() != expected.trim() {
        return false;
    }
    let result = serde_json::json!({"task_journal":{"trace":{"capability_results":journal.capability_results}}});
    let Some(published) = crate::task_artifacts::materialize_scoped_task_artifacts(
        state.skill_rt.files_root(),
        &state.skill_rt.workspace_root,
        &task.task_id,
        &result.to_string(),
    )
    .ok()
    .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok()) else {
        return false;
    };
    let manifests = crate::task_artifacts::manifests_from_result(Some(&published));
    let transcript = manifests.iter().any(|manifest| {
        artifact.artifact_ref.as_deref() == Some(manifest.artifact_ref.as_str())
            && artifact.sha256.as_deref() == Some(manifest.sha256.as_str())
            && artifact.size_bytes == Some(manifest.size_bytes)
    });
    transcript
        && expected
            .lines()
            .filter_map(claw_core::channel_delivery_tokens::parse_legacy_delivery_line_ref)
            .all(|token| {
                manifests
                    .iter()
                    .any(|manifest| manifest.artifact_ref == token.reference)
            })
}
