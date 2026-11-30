use super::*;

fn workbench_manifest() -> skill_sdk::PackageManifest {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    skill_sdk::PackageManifest::load(&workspace.join("optional_skills/photo_organize/skill.toml"))
        .expect("maintained workbench manifest")
}

#[test]
fn workbench_checks_fields_and_choice_values() {
    let form = workbench_manifest().aipp.unwrap().workbench.unwrap();
    let mut fields = BTreeMap::from([("group".into(), "camera_date".into())]);
    let text = workbench_prompt(&form, "zh", &fields).unwrap();
    assert!(text.contains("Simplified Chinese"));
    assert!(text.contains(r#"{"group":"camera_date"}"#));
    fields.insert("group".into(), "unlisted".into());
    assert_eq!(
        workbench_prompt(&form, "zh", &fields),
        Err("aipp_workbench_input_invalid")
    );
    fields.clear();
    assert_eq!(
        workbench_prompt(&form, "zh", &fields),
        Err("aipp_workbench_input_missing")
    );
    fields.insert("group".into(), "camera_date".into());
    fields.insert("hidden".into(), "injected".into());
    assert_eq!(
        workbench_prompt(&form, "en", &fields),
        Err("aipp_workbench_input_invalid")
    );
}

#[test]
fn workbench_requires_a_release_reviewed_form() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let mut manifest = workbench_manifest();
    assert!(reviewed_aipp_workbench(&workspace, &manifest));
    manifest
        .aipp
        .as_mut()
        .unwrap()
        .workbench
        .as_mut()
        .unwrap()
        .instructions
        .insert("en".into(), "An unreviewed instruction.".into());
    assert!(!reviewed_aipp_workbench(&workspace, &manifest));
}

#[test]
fn workbench_history_scopes_results_to_exact_app_and_principal() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE tasks (task_id TEXT, principal_id TEXT, channel TEXT, idempotency_key TEXT,
          status TEXT, result_json TEXT, error_text TEXT, created_at TEXT, updated_at TEXT, payload_json TEXT);",
    ).unwrap();
    for (id, owner, channel, key) in [
        ("owned", "alice", "ui", "aipp-workbench:sample_app:one"),
        ("foreign", "bob", "ui", "aipp-workbench:sample_app:two"),
        (
            "wrong_app",
            "alice",
            "ui",
            "aipp-workbench:sample_app_extra:three",
        ),
        (
            "wrong_channel",
            "alice",
            "wechat",
            "aipp-workbench:sample_app:four",
        ),
    ] {
        db.execute("INSERT INTO tasks VALUES (?1,?2,?3,?4,'succeeded','{\"text\":\"Done\"}',NULL,'now','now','{}')",
            rusqlite::params![id, owner, channel, key]).unwrap();
    }
    let result = read_aipp_workbench_jobs(&db, "alice", "sample_app", None).unwrap();
    let items = result["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["task_id"], "owned");
    assert_eq!(items[0]["result_text"], "Done");
}

#[test]
fn workbench_shipments_have_localized_forms() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for relative in [
        "optional_skills/photo_organize",
        "crates/skills/image_generate",
        "crates/skills/kb",
        "crates/skills/office_workspace",
        "optional_skills/map_merchant",
        "optional_skills/stock",
        "optional_skills/media_download",
    ] {
        let manifest =
            skill_sdk::PackageManifest::load(&workspace.join(relative).join("skill.toml")).unwrap();
        let form = manifest.aipp.unwrap().workbench.unwrap();
        assert!(form.labels.contains_key("zh"));
        assert!(form.labels.contains_key("en"));
        assert!(form.instructions.contains_key("zh"));
    }
}
