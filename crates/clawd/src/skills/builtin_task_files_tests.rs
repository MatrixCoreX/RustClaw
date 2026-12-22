use super::*;

fn manifest(task: &str, id: &str, filename: &str, bytes: &[u8]) -> TaskArtifactManifest {
    TaskArtifactManifest {
        schema_version: 2,
        id: id.into(),
        artifact_ref: canonical_task_artifact_ref(task, id).unwrap(),
        filename: filename.into(),
        kind: "video".into(),
        mime_type: "video/mp4".into(),
        size_bytes: bytes.len() as u64,
        sha256: format!("{:x}", Sha256::digest(bytes)),
        download_url: format!("/v1/tasks/{task}/artifacts/{id}/content"),
        preview_url: None,
    }
}

fn fixture() -> (Connection, String, String) {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE tasks(task_id TEXT,principal_id TEXT,status TEXT,created_at TEXT,payload_json TEXT,result_json TEXT);").unwrap();
    (db, Uuid::new_v4().to_string(), Uuid::new_v4().to_string())
}

fn add_task(db: &Connection, owner: &str, task: &str, files: Vec<TaskArtifactManifest>) {
    db.execute(
        "INSERT INTO tasks VALUES (?1,?2,'succeeded','1700000000',?3,?4)",
        params![
            task,
            owner,
            json!({"text":"采集穿搭"}).to_string(),
            json!({"artifacts":files}).to_string()
        ],
    )
    .unwrap();
}

#[test]
fn search_pages_within_a_task_and_never_crosses_owners() {
    let (db, mine, other) = fixture();
    add_task(
        &db,
        "mine",
        &mine,
        vec![
            manifest(&mine, "a_one", "one.mp4", b"abc"),
            manifest(&mine, "a_two", "two.mp4", b"def"),
        ],
    );
    add_task(
        &db,
        "other",
        &other,
        vec![manifest(&other, "a_three", "secret.mp4", b"xyz")],
    );
    let root = tempfile::tempdir().unwrap();
    let root_path = root.path().canonicalize().unwrap();
    for (id, name, content) in [("a_one", "one.mp4", b"abc"), ("a_two", "two.mp4", b"def")] {
        let path = crate::task_artifacts::delivery_artifact_path(&root_path, &mine, id, name);
        crate::secure_workspace_fs::atomic_create_workspace_file(&root_path, &path, content)
            .unwrap();
    }
    let first = search(
        &db,
        &root_path,
        "mine",
        Search {
            query: Some("穿搭".into()),
            limit: Some(1),
            ..Search::default()
        },
        1700000001,
    )
    .unwrap();
    assert_eq!(first["data"]["items"][0]["filename"], "one.mp4");
    let second = search(
        &db,
        &root_path,
        "mine",
        Search {
            limit: Some(1),
            cursor: first["data"]["next_cursor"].as_str().map(str::to_owned),
            ..Search::default()
        },
        1700000001,
    )
    .unwrap();
    assert_eq!(second["data"]["items"][0]["filename"], "two.mp4");
    assert!(second["data"]["next_cursor"].is_null());
    let wrong_owner = resolve_bundle(
        &db,
        "mine",
        Bundle {
            artifact_refs: vec![canonical_task_artifact_ref(&other, "a_three").unwrap()],
        },
    )
    .unwrap_err();
    assert_eq!(wrong_owner.0, "task_files_reference_unavailable");
}

#[cfg(unix)]
#[test]
fn bundle_writes_one_zip_with_verified_immutable_contents() {
    let (db, mine, _) = fixture();
    let file = manifest(&mine, "a_one", "one.mp4", b"abc");
    add_task(&db, "mine", &mine, vec![file.clone()]);
    let root = tempfile::tempdir().unwrap();
    let root_path = root.path().canonicalize().unwrap();
    let source =
        crate::task_artifacts::delivery_artifact_path(&root_path, &mine, &file.id, &file.filename);
    crate::secure_workspace_fs::atomic_create_workspace_file(&root_path, &source, b"abc").unwrap();
    let refs = Bundle {
        artifact_refs: vec![file.artifact_ref.clone()],
    };
    let entries = resolve_bundle(&db, "mine", refs).unwrap();
    let result = pack(
        &root_path,
        &root_path,
        &Uuid::new_v4().to_string(),
        &entries,
    )
    .unwrap();
    let published = crate::task_artifacts::materialize_scoped_task_artifacts(
        &root_path,
        &root_path,
        &Uuid::new_v4().to_string(),
        &result.to_string(),
    )
    .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&published).unwrap()["artifacts"][0]["filename"],
        "files.zip"
    );
    let archive =
        std::fs::File::open(result["extra"]["artifacts"][0]["path"].as_str().unwrap()).unwrap();
    let mut zip = zip::ZipArchive::new(archive).unwrap();
    let mut data = Vec::new();
    zip.by_name("01-one.mp4")
        .unwrap()
        .read_to_end(&mut data)
        .unwrap();
    assert_eq!(data, b"abc");
    std::fs::write(source, b"bad").unwrap();
    assert_eq!(
        pack(
            &root_path,
            &root_path,
            &Uuid::new_v4().to_string(),
            &entries
        )
        .unwrap_err()
        .0,
        "task_files_reference_unavailable"
    );
}

#[cfg(unix)]
#[test]
fn originals_keep_distinct_files_and_reject_changed_content() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().canonicalize().unwrap();
    let prior = Uuid::new_v4().to_string();
    let target = Uuid::new_v4().to_string();
    let files = vec![
        (
            prior.clone(),
            manifest(&prior, "a_first", "clip.mp4", b"abc"),
        ),
        (
            prior.clone(),
            manifest(&prior, "a_second", "next.mp4", b"xyz"),
        ),
    ];
    for ((_, file), body) in files.iter().zip([b"abc", b"xyz"]) {
        let src =
            crate::task_artifacts::delivery_artifact_path(&path, &prior, &file.id, &file.filename);
        crate::secure_workspace_fs::atomic_create_workspace_file(&path, &src, body).unwrap();
    }
    let result = originals(&path, &path, &target, &files).unwrap();
    let raw = crate::task_artifacts::materialize_scoped_task_artifacts(
        &path,
        &path,
        &target,
        &result.to_string(),
    )
    .unwrap();
    let parsed: Value = serde_json::from_str(&raw).unwrap();
    let outputs = manifests_from_result(Some(&parsed));
    assert_eq!(outputs.len(), 2);
    for (_, source) in &files {
        assert!(outputs.iter().any(|m| m.sha256 == source.sha256
            && m.filename == source.filename
            && m.artifact_ref != source.artifact_ref));
    }
    let src = crate::task_artifacts::delivery_artifact_path(&path, &prior, "a_second", "next.mp4");
    std::fs::write(src, b"bad").unwrap();
    assert_eq!(
        originals(&path, &path, &target, &files).unwrap_err().0,
        "task_files_reference_unavailable"
    );
}
