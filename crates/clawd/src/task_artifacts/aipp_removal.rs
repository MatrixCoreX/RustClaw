use super::*;

/// Only files in this task's delivery and invocation stores are eligible.
pub(crate) fn remove_task_download_files(
    delivery_root: &Path,
    selected: &[(String, Value)],
    mut invocation_workspace: impl FnMut(&str) -> Option<PathBuf>,
) -> anyhow::Result<usize> {
    use std::collections::{BTreeMap, BTreeSet};

    let delivery_root = delivery_root.canonicalize()?;
    let mut targets = BTreeMap::<PathBuf, BTreeSet<PathBuf>>::new();
    for (task_id, result) in selected {
        let artifacts = manifests_from_result(Some(result));
        if artifacts.is_empty() {
            continue;
        }
        let invocation_store = invocation_workspace(task_id)
            .and_then(|workspace| workspace.canonicalize().ok())
            .and_then(|workspace| {
                let directory = claw_core::workspace_state::workspace_artifacts_root(&workspace)
                    .join("skill-invocations")
                    .join(machine_path_component(task_id, "task"));
                (directory.canonicalize().ok().as_ref() == Some(&directory))
                    .then_some((workspace, directory))
            });
        for manifest in artifacts {
            if manifest_task_id(&manifest) != Some(task_id.as_str()) {
                continue;
            }
            targets
                .entry(delivery_root.clone())
                .or_default()
                .insert(delivery_artifact_path(
                    &delivery_root,
                    task_id,
                    &manifest.id,
                    &manifest.filename,
                ));
            if let Some((workspace, directory)) = &invocation_store {
                let source = ArtifactSource {
                    id: None,
                    path: String::new(),
                    filename: Some(manifest.filename),
                    mime_type: None,
                    size_bytes: Some(manifest.size_bytes),
                    sha256: Some(manifest.sha256),
                };
                let matches = matching_invocation_file_paths(
                    workspace,
                    task_id,
                    &source,
                    MAX_INVOCATION_DIGEST_SEARCH_FILES,
                );
                targets.entry(workspace.clone()).or_default().extend(
                    matches
                        .into_iter()
                        .filter(|path| path.starts_with(directory)),
                );
            }
        }
    }
    let mut removed = 0;
    for (workspace, paths) in targets {
        removed += remove_download_paths(&workspace, paths)?;
    }
    Ok(removed)
}

pub(crate) fn remove_download_paths(
    root: &Path,
    paths: impl IntoIterator<Item = PathBuf>,
) -> anyhow::Result<usize> {
    let mut removed = 0;
    for path in paths {
        match crate::secure_workspace_fs::remove_workspace_file(root, &path) {
            Ok(()) => removed += 1,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn aipp_removal_deletes_only_selected_download_and_matching_invocation_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let task_id = "selected";
        let filename = "video.mp4";
        let data = b"video fixture";
        let digest = format!("{:x}", Sha256::digest(data));
        let destination = delivery_artifact_path(&root, task_id, "fixture", filename);
        let other_destination = delivery_artifact_path(&root, "other", "fixture", filename);
        let owner_workspace = root.join("owner");
        let invocation = claw_core::workspace_state::workspace_artifacts_root(&owner_workspace)
            .join("skill-invocations")
            .join(task_id)
            .join("step-01");
        let source = invocation.join(filename);
        let duplicate = invocation.join("duplicate.mp4");
        let unrelated = invocation.join("unrelated.mp4");
        let user_source = root.join(filename);
        for path in [
            &destination,
            &other_destination,
            &source,
            &duplicate,
            &user_source,
        ] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        }
        fs::write(&unrelated, b"other fixture").unwrap();
        let manifest = |owner: &str| {
            json!({
                "schema_version": 1, "id": "fixture", "filename": filename,
                "kind": "video", "mime_type": "video/mp4", "size_bytes": data.len(),
                "sha256": digest,
                "download_url": format!("/v1/tasks/{owner}/artifacts/fixture/content"),
            })
        };
        let tasks = [(
            task_id.to_string(),
            json!({
                "artifacts": [manifest(task_id), manifest("other"), manifest(task_id)],
            }),
        )];
        let remove =
            || remove_task_download_files(&root, &tasks, |_| Some(owner_workspace.clone()));
        assert_eq!(remove().unwrap(), 3);
        assert_eq!(remove().unwrap(), 0);
        assert!(!destination.exists());
        assert!(!source.exists());
        assert!(!duplicate.exists());
        for path in [other_destination, unrelated, user_source] {
            assert!(path.is_file());
        }
    }
}
