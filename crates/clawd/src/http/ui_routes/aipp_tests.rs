use super::*;

#[path = "aipp_activity_index_tests.rs"]
mod activity_indexes;

#[path = "aipp_activity_page_tests.rs"]
mod activity_pages;

#[path = "aipp_items_state_tests.rs"]
mod items_state;

#[path = "aipp_shared_query_tests.rs"]
mod shared_query;

#[tokio::test]
async fn ordinary_catalog_exposes_only_installed_owner_scoped_apps() {
    let state = AppState::test_default_with_fixture_provider().with_seeded_db_schema();
    state.seed_test_auth_identity("ordinary-aipp-user", "user");
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-agent-key",
        axum::http::HeaderValue::from_static("ordinary-aipp-user"),
    );

    let (status, Json(response)) = get_aipp_catalog(State(state), headers).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(response.data.unwrap()["apps"], json!([]));
}

fn fixture_root() -> PathBuf {
    let root = std::env::temp_dir().join(format!("aipp-test-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(root.join("records")).expect("records directory");
    fs::create_dir_all(root.join("exports/video_covers")).expect("preview directory");
    fs::create_dir_all(root.join("exports/images")).expect("image preview directory");
    root
}

fn write_record(root: &Path, sequence: u64, value: Value) {
    fs::write(
        root.join("records").join(format!("{sequence:012}.json")),
        serde_json::to_vec(&value).expect("record JSON"),
    )
    .expect("write record");
}

fn task_activity_db() -> rusqlite::Connection {
    let db = rusqlite::Connection::open_in_memory().expect("activity database");
    db.execute_batch(
        r#"
        CREATE TABLE tasks (
            task_id TEXT PRIMARY KEY,
            idempotency_key TEXT,
            channel TEXT NOT NULL,
            status TEXT NOT NULL,
            payload_json TEXT NOT NULL,
            result_json TEXT,
            error_text TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE TABLE task_event_stream (
            task_id TEXT NOT NULL,
            event_json TEXT NOT NULL,
            created_at_ms INTEGER NOT NULL
        );
        CREATE TABLE task_event_archive (
            task_id TEXT NOT NULL,
            event_json TEXT NOT NULL,
            created_at_ms INTEGER NOT NULL
        );
        "#,
    )
    .expect("activity schema");
    db
}

#[test]
fn task_activity_count_uses_event_membership_not_a_full_task_scan() {
    let db = task_activity_db();
    let sql =
        format!("EXPLAIN QUERY PLAN SELECT COUNT(*) FROM tasks {AIPP_TASK_ACTIVITY_MATCH_SQL}");
    let mut statement = db.prepare(&sql).unwrap();
    let plan = statement
        .query_map(
            rusqlite::named_params! {
                ":skill_name": "fixture", ":channel": Option::<&str>::None,
                ":status": Option::<&str>::None, ":communication_only": 0,
                ":needle": Option::<&str>::None, ":hidden_json": "[]",
                ":cleared_through_event_ms": 0,
            },
            |row| row.get::<_, String>(3),
        )
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        !plan.iter().any(|line| line.starts_with("SCAN tasks")),
        "{plan:?}"
    );
    assert!(
        !plan.iter().any(|line| line.contains("CORRELATED")),
        "{plan:?}"
    );
}

fn insert_task_activity(
    db: &rusqlite::Connection,
    task_id: &str,
    channel: &str,
    status: &str,
    skill: &str,
    action_ref: &str,
    archived: bool,
) {
    let payload = json!({
        "text": format!("process https://media.example.test/{task_id}?v=1"),
        "context_token": "must-not-leak",
    });
    let result = json!({
        "text": format!("processed {task_id}"),
        "task_journal": { "secret": "must-not-leak" },
        "artifacts": [{
            "id": "artifact-1",
            "filename": "result.txt",
            "kind": "file",
            "mime_type": "text/plain",
            "size_bytes": 12,
            "download_url": format!("/v1/tasks/{task_id}/artifacts/artifact-1/content"),
            "local_path": "/private/result.txt",
        }],
    });
    db.execute(
        "INSERT INTO tasks(task_id, channel, status, payload_json, result_json, error_text, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, NULL, '100', '101')",
        rusqlite::params![task_id, channel, status, payload.to_string(), result.to_string()],
    )
    .expect("task row");
    let event = json!({
        "event_kind": "tool_finished",
        "payload": {
            "skill": skill,
            "requested_action_ref": action_ref,
        }
    });
    let table = if archived {
        "task_event_archive"
    } else {
        "task_event_stream"
    };
    db.execute(
        &format!("INSERT INTO {table}(task_id, event_json, created_at_ms) VALUES (?1, ?2, 1000)"),
        rusqlite::params![task_id, event.to_string()],
    )
    .expect("activity event");
}

fn insert_task_activity_event(
    db: &rusqlite::Connection,
    task_id: &str,
    skill: &str,
    action_ref: &str,
    created_at_ms: i64,
) {
    let event = json!({
        "event_kind": "tool_finished",
        "payload": {
            "skill": skill,
            "requested_action_ref": action_ref,
        }
    });
    db.execute(
        "INSERT INTO task_event_stream(task_id, event_json, created_at_ms) VALUES (?1, ?2, ?3)",
        rusqlite::params![task_id, event.to_string(), created_at_ms],
    )
    .expect("additional activity event");
}

#[test]
fn task_activity_page_projects_current_and_archived_skill_tasks_without_secrets() {
    let db = task_activity_db();
    insert_task_activity(
        &db,
        "task-current",
        "wechat",
        "succeeded",
        "media_download",
        "media_download.download",
        false,
    );
    insert_task_activity_event(
        &db,
        "task-current",
        "media_download",
        "media_download.capabilities",
        1001,
    );
    insert_task_activity(
        &db,
        "task-archived",
        "ui",
        "succeeded",
        "media_download",
        "local_asr.transcribe",
        true,
    );
    insert_task_activity(
        &db,
        "task-other",
        "telegram",
        "succeeded",
        "another_skill",
        "another_skill.run",
        false,
    );

    let page = read_aipp_task_activity_page(
        &db,
        "media_download",
        "all",
        0,
        &[],
        &AippMediaQuery::default(),
    )
    .expect("activity page");
    let items = page["items"].as_array().expect("items");
    assert_eq!(items.len(), 2);
    assert_eq!(page["page_item_count"], 2);
    assert_eq!(page["total_item_count"], 2);
    assert_eq!(items[0]["task_id"], "task-archived");
    assert_eq!(items[0]["channel"], "ui");
    assert_eq!(items[1]["channel"], "wechat");
    assert_eq!(
        items[1]["source_urls"][0],
        "https://media.example.test/task-current?v=1"
    );
    assert_eq!(items[1]["actions"][0], "media_download.download");
    assert_eq!(
        items[1]["artifacts"][0]["download_url"],
        "/v1/tasks/task-current/artifacts/artifact-1/content"
    );
    let external_only = read_aipp_task_activity_page(
        &db,
        "media_download",
        "communication",
        0,
        &[],
        &AippMediaQuery::default(),
    )
    .expect("communication-only activity page");
    assert_eq!(external_only["page_item_count"], 1);
    assert_eq!(external_only["total_item_count"], 1);
    assert_eq!(external_only["items"][0]["channel"], "wechat");
    let encoded = serde_json::to_string(&page).expect("page JSON");
    assert!(!encoded.contains("context_token"));
    assert!(!encoded.contains("must-not-leak"));
    assert!(!encoded.contains("local_path"));
    assert!(!encoded.contains("/private/result.txt"));
}

#[test]
fn task_activity_page_ignores_capability_probe_without_business_execution() {
    let db = task_activity_db();
    insert_task_activity(
        &db,
        "task-discovery-preview",
        "ui",
        "succeeded",
        "media_download",
        "media_download.capabilities",
        false,
    );
    insert_task_activity_event(
        &db,
        "task-discovery-preview",
        "media_discovery",
        "media_discovery.preview_enable",
        1001,
    );

    let download_page = read_aipp_task_activity_page(
        &db,
        "media_download",
        "all",
        0,
        &[],
        &AippMediaQuery::default(),
    )
    .expect("media download activity page");
    assert_eq!(download_page["page_item_count"], 0);
    assert_eq!(download_page["total_item_count"], 0);
    assert!(owned_aipp_task_activity_ids(
        &db,
        "media_download",
        &["task-discovery-preview".to_string()]
    )
    .expect("owned activity ids")
    .is_empty());
}

#[test]
fn generic_task_activity_projects_wechat_channels_media_and_login_failures() {
    let success = task_activity_item(
        1,
        "wechat-channels-success",
        "wechat",
        "succeeded",
        r#"{"text":"下载 https://weixin.qq.com/sph/A88dF8Ju34"}"#,
        Some(
            r#"{"text":"已提取视频和平台文案。","artifacts":[{"id":"video-1","filename":"channels.mp4","kind":"video","mime_type":"video/mp4","size_bytes":12428049,"download_url":"/v1/tasks/wechat-channels-success/artifacts/video-1/content","preview_url":"/v1/tasks/wechat-channels-success/artifacts/video-1/preview"},{"id":"article-1","filename":"channels_article.txt","kind":"file","mime_type":"text/plain","size_bytes":128,"download_url":"/v1/tasks/wechat-channels-success/artifacts/article-1/content"}]}"#,
        ),
        None,
        "100",
        "101",
        1_000,
        Some("media_download.download"),
    );
    assert_eq!(
        success["source_urls"][0],
        "https://weixin.qq.com/sph/A88dF8Ju34"
    );
    assert_eq!(success["artifacts"].as_array().map(Vec::len), Some(2));
    assert_eq!(success["artifacts"][0]["kind"], "video");
    assert_eq!(
        success["artifacts"][0]["preview_url"],
        "/v1/tasks/wechat-channels-success/artifacts/video-1/preview"
    );
    assert_eq!(success["artifacts"][1]["filename"], "channels_article.txt");

    let login_failure = task_activity_item(
        2,
        "wechat-channels-login",
        "ui",
        "failed",
        r#"{"text":"下载 https://weixin.qq.com/sph/LoginNeeded"}"#,
        None,
        Some("需要在打开的官方页面完成登录后重试。"),
        "102",
        "103",
        1_001,
        Some("media_download.download"),
    );
    assert_eq!(login_failure["status"], "failed");
    assert_eq!(
        login_failure["source_urls"][0],
        "https://weixin.qq.com/sph/LoginNeeded"
    );
    assert_eq!(
        login_failure["error_text"],
        "需要在打开的官方页面完成登录后重试。"
    );
}

#[test]
fn task_activity_projects_direct_skill_share_and_sanitizes_structured_failures() {
    let structured_error = r#"__RC_SKILL_ERROR__:{"skill":"media_download","error_code":"resource_admission_unavailable","error_text":"resource_admission_unavailable","extra":{"schema_version":1,"source_skill":"media_download","status":"error","error_code":"resource_admission_unavailable","message_key":"clawd.execution.resource_admission_unavailable","retryable":true}}"#;
    let item = task_activity_item(
        3,
        "direct-media-failure",
        "ui",
        "failed",
        r#"{"skill_name":"media_download","args":{"action":"download","share":"下载 https://v.douyin.com/example/"},"user_key":"must-not-leak"}"#,
        Some(&json!({ "text": structured_error }).to_string()),
        Some(structured_error),
        "104",
        "105",
        1_002,
        Some("media_download.download"),
    );

    assert_eq!(item["input_text"], "下载 https://v.douyin.com/example/");
    assert_eq!(item["source_urls"][0], "https://v.douyin.com/example/");
    assert_eq!(item["result_text"], "");
    assert_eq!(item["error_text"], "resource_admission_unavailable");
    let encoded = serde_json::to_string(&item).expect("item JSON");
    assert!(!encoded.contains("__RC_SKILL_ERROR__"));
    assert!(!encoded.contains("must-not-leak"));
}

#[test]
fn task_activity_search_matches_direct_skill_share() {
    let db = task_activity_db();
    let task_id = "direct-share-search";
    let payload = json!({
        "skill_name": "media_download",
        "args": {
            "action": "download",
            "share": "下载 https://v.douyin.com/UniqueShare/",
        },
    });
    db.execute(
        "INSERT INTO tasks(task_id, channel, status, payload_json, result_json, error_text, created_at, updated_at)
         VALUES (?1, 'ui', 'succeeded', ?2, '{\"text\":\"done\"}', NULL, '106', '107')",
        rusqlite::params![task_id, payload.to_string()],
    )
    .expect("direct task row");
    let event = json!({
        "event_kind": "tool_finished",
        "payload": {
            "skill": "media_download",
            "requested_action_ref": "media_download.download",
        },
    });
    db.execute(
        "INSERT INTO task_event_stream(task_id, event_json, created_at_ms) VALUES (?1, ?2, 1003)",
        rusqlite::params![task_id, event.to_string()],
    )
    .expect("direct task event");

    let page = read_aipp_task_activity_page(
        &db,
        "media_download",
        "all",
        0,
        &[],
        &AippMediaQuery {
            query: Some("uniqueshare".to_string()),
            ..AippMediaQuery::default()
        },
    )
    .expect("direct share search page");
    assert_eq!(page["page_item_count"], 1);
    assert_eq!(page["items"][0]["task_id"], task_id);
    assert_eq!(
        page["items"][0]["source_urls"][0],
        "https://v.douyin.com/UniqueShare/"
    );
}

#[test]
fn task_activity_page_filters_channels_search_and_uses_stable_cursors() {
    let db = task_activity_db();
    for (task_id, channel) in [
        ("task-one", "wechat"),
        ("task-two", "ui"),
        ("task-three", "wechat"),
    ] {
        insert_task_activity(
            &db,
            task_id,
            channel,
            "succeeded",
            "media_download",
            "media_download.download",
            false,
        );
    }
    let first = read_aipp_task_activity_page(
        &db,
        "media_download",
        "communication",
        0,
        &[],
        &AippMediaQuery {
            limit: Some(1),
            channel: Some("wechat".to_string()),
            query: Some("PROCESSED".to_string()),
            ..AippMediaQuery::default()
        },
    )
    .expect("first activity page");
    assert_eq!(first["page_item_count"], 1);
    assert_eq!(first["total_item_count"], 2);
    assert_eq!(first["items"][0]["task_id"], "task-three");
    let cursor = first["next_cursor_sequence"].as_u64().expect("cursor");
    let second = read_aipp_task_activity_page(
        &db,
        "media_download",
        "communication",
        0,
        &[],
        &AippMediaQuery {
            limit: Some(1),
            channel: Some("wechat".to_string()),
            cursor_sequence: Some(cursor),
            ..AippMediaQuery::default()
        },
    )
    .expect("second activity page");
    assert_eq!(second["page_item_count"], 1);
    assert_eq!(second["total_item_count"], 2);
    assert_eq!(second["items"][0]["task_id"], "task-one");

    let invalid = read_aipp_task_activity_page(
        &db,
        "media_download",
        "communication",
        0,
        &[],
        &AippMediaQuery {
            channel: Some("unknown".to_string()),
            ..AippMediaQuery::default()
        },
    )
    .expect_err("invalid channel");
    assert_eq!(invalid, "aipp_task_activity_filter_invalid");
}

#[test]
fn collection_download_view_requires_own_collection_and_projects_batch_failures() {
    let db = task_activity_db();
    for (task_id, skill) in [
        ("collection-only", "fixture_collection"),
        ("combined", "fixture_collection"),
        ("resumed-failure", "fixture_collection"),
        ("other-app", "different_collection"),
    ] {
        insert_task_activity(
            &db,
            task_id,
            "wechat",
            if task_id == "resumed-failure" { "failed" } else { "succeeded" },
            skill,
            &format!("{skill}.run_once"),
            false,
        );
    }
    let resumed = json!({
        "task_journal":{"summary":{"task_checkpoint":{"capability_results":[
            {"data":{"extra":{"collection_download":{
                "schema_version":1,"part":"downloader","requested":1,"succeeded":0,"failed":1,
                "items":[{"platform":"kuaishou","status":"failed","error_code":"media_not_found"}]
            }}}}
        ]}}}
    });
    db.execute(
        "UPDATE tasks SET result_json=?1 WHERE task_id='resumed-failure'",
        [resumed.to_string()],
    )
    .unwrap();
    for id in ["combined", "other-app"] {
        let evidence = json!({
            "task_journal":{"trace":{"capability_results":[{"data":{"extra":{"collection_download":{
                "schema_version":1,"requested":6,"succeeded":1,"failed":5,"items":[{"platform":"tiktok","status":"succeeded",
                    "file_count":1,"share":"https://www.tiktok.com/@fixture/video/111"},
                    {"platform":"tiktok","status":"failed","error_code":"media_not_found","file_count":0,
                     "share":"https://www.tiktok.com/@fixture/video/222"}]
            }}}}]}},
            "artifacts":[{"id":"a_fixture","filename":"01-video.mp4","kind":"video","mime_type":"video/mp4",
                "download_url":format!("/v1/tasks/{id}/artifacts/a_fixture/content")}],
        });
        db.execute(
            "UPDATE tasks SET result_json=?1 WHERE task_id=?2",
            rusqlite::params![evidence.to_string(), id],
        )
        .unwrap();
    }
    let page = read_aipp_task_activity_page(
        &db,
        "fixture_collection",
        "all",
        0,
        &[],
        &AippMediaQuery {
            view: Some("downloads".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(page["total_item_count"], 2);
    let items = page["items"].as_array().unwrap();
    let failed = items.iter().find(|item| item["task_id"] == "resumed-failure").unwrap();
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["collection_download"]["failed"], 1);
    let item = items.iter().find(|item| item["task_id"] == "combined").unwrap();
    assert_eq!(item["task_id"], "combined");
    assert_eq!(item["artifacts"][0]["filename"], "01-video.mp4");
    assert_eq!(item["collection_download"]["requested"], 6);
    assert_eq!(item["collection_download"]["succeeded"], 1);
    assert_eq!(item["collection_download"]["failed"], 5);
    assert_eq!(
        item["collection_download"]["items"][1]["error_code"],
        "media_not_found"
    );
}

#[test]
fn collection_download_combines_rendered_and_downloader_receipts_once() {
    let rendered = json!({
        "schema_version": 1, "part": "rendered", "requested": 3, "succeeded": 3,
        "failed": 0, "items": [{"platform": "demo", "status": "succeeded", "file_count": 1}],
    });
    let other = json!({
        "schema_version": 1, "requested": 6, "succeeded": 0, "failed": 6,
        "items": [{"platform": "demo", "status": "failed", "error_code": "media_not_found"}],
    });
    let result = aipp_collection_download(&json!({
        "extra": {"collection_download": rendered},
        "task_journal": {
            "trace": {"capability_results": [{"data": {"extra": {"collection_download": rendered}}}]},
            "summary": {"task_checkpoint": {"capability_results": [
                {"data": {"extra": {"collection_download": rendered}}},
                {"data": {"output": {"extra": {"collection_download": other}}}}
            ]}}
        }
    }))
    .unwrap();
    assert_eq!(result["requested"], 9);
    assert_eq!(result["succeeded"], 3);
    assert_eq!(result["failed"], 6);
    assert_eq!(result["items"].as_array().unwrap().len(), 2);
}

#[test]
fn download_storage_cache_reuses_a_read_and_invalidates_after_file_removal() {
    let root = tempfile::tempdir().unwrap();
    let read = |size| Ok(AippDownloadStorage {
        schema_version: 1, used_bytes: size, file_count: u64::from(size > 0), partial: false,
    });
    let cached = |size| cached_aipp_download_storage(root.path(), "example", false, false, || read(size)).unwrap();
    assert_eq!(cached(4096).used_bytes, 4096);
    assert_eq!(cached(0).used_bytes, 4096);
    invalidate_aipp_download_storage(root.path());
    assert_eq!(cached(0).used_bytes, 0);
    invalidate_aipp_download_storage(root.path());
}

#[test]
fn download_storage_separates_collection_and_standalone_retained_files() {
    let db = task_activity_db();
    let root = tempfile::tempdir().unwrap();
    let fixture = |id: &str, skill: &str, collection: bool, keeps_file: bool, bytes: usize| {
        insert_task_activity(
            &db,
            id,
            "ui",
            "succeeded",
            skill,
            &format!("{skill}.run"),
            false,
        );
        if collection {
            insert_task_activity_event(
                &db,
                id,
                "fixture_downloader",
                "fixture_downloader.batch",
                2000,
            );
        }
        let manifest = json!({
            "schema_version": 1, "id": "test-video", "filename": "video.mp4",
            "kind": "video", "mime_type": "video/mp4", "size_bytes": bytes,
            "sha256": "a".repeat(64),
            "download_url": format!("/v1/tasks/{id}/artifacts/test-video/content"),
        });
        let extra = if collection {
            json!({"collection_download":{"schema_version":1}})
        } else {
            json!({})
        };
        let result = json!({"artifacts":[manifest, manifest],"extra":extra});
        db.execute(
            "UPDATE tasks SET result_json=?1 WHERE task_id=?2",
            rusqlite::params![result.to_string(), id],
        )
        .unwrap();
        if !keeps_file {
            return 0;
        }
        let path = crate::task_artifacts::delivery_artifact_path(
            root.path(),
            id,
            "test-video",
            "video.mp4",
        );
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, vec![7; bytes]).unwrap();
        let metadata = fs::metadata(path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            metadata.blocks() * 512
        }
        #[cfg(not(unix))]
        metadata.len()
    };
    let collected_bytes = fixture("collection-task", "fixture_collection", true, true, 5_000);
    let download_bytes = fixture("standalone-task", "fixture_downloader", false, true, 9_000);
    fixture("deleted-task", "fixture_downloader", false, false, 10_000);
    fixture("unrelated-task", "other_fixture", false, true, 11_000);

    let collection =
        read_aipp_download_storage(&db, root.path(), "fixture_collection", false, true).unwrap();
    let standalone =
        read_aipp_download_storage(&db, root.path(), "fixture_downloader", false, false).unwrap();
    assert_eq!(
        (
            collection.used_bytes,
            collection.file_count,
            collection.partial
        ),
        (collected_bytes, 1, false)
    );
    assert_eq!(
        (
            standalone.used_bytes,
            standalone.file_count,
            standalone.partial
        ),
        (download_bytes, 1, false)
    );
}

#[test]
fn task_activity_clear_event_time_hides_only_older_view_records() {
    let db = task_activity_db();
    insert_task_activity(
        &db,
        "task-before-clear",
        "wechat",
        "succeeded",
        "media_download",
        "media_download.download",
        false,
    );
    let cleared_through_event_ms = 1000;
    insert_task_activity(
        &db,
        "task-after-clear",
        "ui",
        "succeeded",
        "media_download",
        "media_download.download",
        false,
    );
    db.execute(
        "UPDATE task_event_stream SET created_at_ms = 1001 WHERE task_id = 'task-after-clear'",
        [],
    )
    .expect("advance activity event time");

    let page = read_aipp_task_activity_page(
        &db,
        "media_download",
        "all",
        cleared_through_event_ms,
        &[],
        &AippMediaQuery::default(),
    )
    .expect("activity page after clear");

    assert_eq!(page["page_item_count"], 1);
    assert_eq!(page["total_item_count"], 1);
    assert_eq!(page["items"][0]["task_id"], "task-after-clear");
    let source_task_count = db
        .query_row("SELECT COUNT(*) FROM tasks", [], |row| row.get::<_, i64>(0))
        .expect("source task count");
    assert_eq!(source_task_count, 2);
}

#[test]
fn task_activity_hidden_ids_leave_source_tasks_and_other_skills_untouched() {
    let db = task_activity_db();
    insert_task_activity(
        &db,
        "task-keep",
        "wechat",
        "succeeded",
        "media_download",
        "media_download.download",
        false,
    );
    insert_task_activity(
        &db,
        "task-hide",
        "ui",
        "succeeded",
        "media_download",
        "local_asr.transcribe",
        false,
    );
    insert_task_activity(
        &db,
        "task-other",
        "telegram",
        "succeeded",
        "another_skill",
        "another_skill.run",
        false,
    );

    let owned = owned_aipp_task_activity_ids(
        &db,
        "media_download",
        &[
            "task-keep".to_string(),
            "task-hide".to_string(),
            "task-other".to_string(),
        ],
    )
    .expect("owned activity ids");
    assert_eq!(owned.len(), 2);
    assert!(owned.contains("task-keep"));
    assert!(owned.contains("task-hide"));
    assert!(!owned.contains("task-other"));

    let page = read_aipp_task_activity_page(
        &db,
        "media_download",
        "all",
        0,
        &["task-hide".to_string()],
        &AippMediaQuery::default(),
    )
    .expect("page without hidden activity");
    assert_eq!(page["page_item_count"], 1);
    assert_eq!(page["total_item_count"], 1);
    assert_eq!(page["items"][0]["task_id"], "task-keep");
    let source_task_count = db
        .query_row("SELECT COUNT(*) FROM tasks", [], |row| row.get::<_, i64>(0))
        .expect("source task count");
    assert_eq!(source_task_count, 3);
    assert_eq!(
        normalize_aipp_task_ids(&[]).expect_err("empty remove"),
        "aipp_task_activity_remove_empty"
    );
    assert_eq!(
        normalize_aipp_task_ids(&["bad id".to_string()]).expect_err("invalid remove"),
        "aipp_task_activity_remove_invalid"
    );
    assert_eq!(
        normalize_aipp_record_sequences(&[]).expect_err("empty collection remove"),
        "aipp_media_remove_empty"
    );
    assert_eq!(
        normalize_aipp_record_sequences(&[0]).expect_err("invalid collection remove"),
        "aipp_media_remove_invalid"
    );
}

#[test]
fn media_page_is_newest_first_filtered_and_field_bounded() {
    let root = fixture_root();
    write_record(
        &root,
        1,
        json!({
            "global_sequence": 1,
            "sequence": 1,
            "kind": "image",
            "platform": "xiaohongshu",
            "title": "First useful note",
            "platform_text": "visible copy",
            "recognized_text": "alpha",
            "image_url": "https://images.example.test/one.webp",
            "image_screenshot_path": "images/one.png",
            "source_page_url": "https://source.example.test/one",
            "engagement": {
                "schema_version": 1,
                "platform": "xiaohongshu",
                "captured_at": "2026-09-07T00:00:00Z",
                "metrics": {
                    "likes": { "display": "1.2万" },
                    "comments": { "display": "318", "value": 318 },
                    "unknown": { "display": "must-not-leak" }
                }
            },
            "secret": "must-not-leak",
        }),
    );
    write_record(
        &root,
        2,
        json!({
            "global_sequence": 2,
            "sequence": 1,
            "kind": "video",
            "platform": "douyin",
            "title": "Second useful clip",
            "recognized_text": "beta",
            "cover_screenshot_path": "video_covers/two.png",
            "video_page_url": "http://insecure.example.test/two",
        }),
    );

    let page = read_aipp_media_page(
        &root,
        &AippMediaQuery {
            limit: Some(10),
            query: Some("USEFUL".to_string()),
            ..AippMediaQuery::default()
        },
    )
    .expect("media page");
    let items = page["items"].as_array().expect("items");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["global_sequence"], 2);
    assert_eq!(items[1]["global_sequence"], 1);
    assert!(items[0].get("secret").is_none());
    assert!(items[0].get("recognized_text").is_none());
    assert!(items[1].get("recognized_text").is_none());
    assert!(items[0]["source_url"].is_null());
    assert_eq!(
        items[1]["engagement"]["metrics"]["likes"]["display"],
        "1.2万"
    );
    assert_eq!(items[1]["engagement"]["metrics"]["comments"]["value"], 318);
    assert!(items[1]["engagement"]["metrics"].get("unknown").is_none());
    assert_eq!(items[1]["preview_available"], true);
    assert_eq!(page["matching_total"], 2);

    let legacy_ocr_search = read_aipp_media_page(
        &root,
        &AippMediaQuery {
            query: Some("alpha".to_string()),
            ..AippMediaQuery::default()
        },
    )
    .expect("legacy OCR search");
    assert_eq!(legacy_ocr_search["matching_total"], 0);
    fs::remove_dir_all(root).expect("remove fixture");
}

#[test]
fn media_page_bounds_skill_owned_copy_and_ignores_oversized_records() {
    let root = fixture_root();
    write_record(
        &root,
        1,
        json!({
            "global_sequence": 1,
            "kind": "image",
            "platform": "test",
            "title": "a".repeat(700),
            "platform_text": "b".repeat(40_000),
            "recognized_text": "b".repeat(40_000),
        }),
    );
    fs::write(
        root.join("records/000000000002.json"),
        vec![b'x'; AIPP_MEDIA_RECORD_MAX_BYTES as usize + 1],
    )
    .expect("oversized record");

    let page = read_aipp_media_page(&root, &AippMediaQuery::default()).expect("media page");
    let items = page["items"].as_array().expect("items");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["title"].as_str().map(str::len), Some(512));
    assert_eq!(
        items[0]["platform_text"].as_str().map(str::len),
        Some(32_768)
    );
    assert!(items[0].get("recognized_text").is_none());
    fs::remove_dir_all(root).expect("remove fixture");
}

#[test]
fn media_page_keeps_bounded_state_when_no_records_exist() {
    let root = fixture_root();
    fs::remove_dir_all(root.join("records")).expect("remove records directory");
    fs::write(
        root.join("state.json"),
        serde_json::to_vec(&json!({
            "updated_at": "2026-09-07T12:00:00Z",
            "platforms": {
                "douyin": { "state": "enabled", "enabled": true, "paused": false }
            }
        }))
        .expect("state JSON"),
    )
    .expect("write state");

    let page = read_aipp_media_page(&root, &AippMediaQuery::default()).expect("media page");
    assert_eq!(page["items"].as_array().map(Vec::len), Some(0));
    assert_eq!(page["platform_states"]["douyin"]["enabled"], true);
    assert_eq!(page["updated_at"], "2026-09-07T12:00:00Z");
    fs::remove_dir_all(root).expect("remove fixture");
}

#[test]
fn media_page_exposes_platforms_observed_in_one_shot_results() {
    let root = fixture_root();
    write_record(
        &root,
        1,
        json!({
            "global_sequence": 1,
            "sequence": 1,
            "kind": "image",
            "platform": "new-platform",
            "title": "one-shot result",
        }),
    );

    let page = read_aipp_media_page(&root, &AippMediaQuery::default()).expect("media page");
    assert_eq!(page["platform_states"]["new-platform"]["state"], "unknown");
    assert_eq!(page["platform_states"]["new-platform"]["enabled"], false);
    assert_eq!(page["platform_states"]["new-platform"]["paused"], false);
    fs::remove_dir_all(root).expect("remove fixture");
}

#[test]
fn media_page_exposes_every_platform_declared_by_the_skill() {
    let root = fixture_root();
    fs::remove_dir_all(root.join("records")).expect("remove records directory");
    let declared = declared_media_platforms(&json!({
        "type": "object",
        "properties": {
            "platform": {
                "type": "string",
                "enum": ["douyin", "xiaohongshu", "kuaishou", "toutiao", "weibo"]
            }
        }
    }));

    let page = read_aipp_media_page_with_platforms(
        &root,
        &AippMediaQuery::default(),
        &BTreeSet::new(),
        &declared,
    )
    .expect("media page");
    assert_eq!(
        page["platform_states"]
            .as_object()
            .map(|states| states.keys().cloned().collect::<Vec<_>>()),
        Some(vec![
            "douyin".to_string(),
            "kuaishou".to_string(),
            "toutiao".to_string(),
            "weibo".to_string(),
            "xiaohongshu".to_string(),
        ])
    );
    fs::remove_dir_all(root).expect("remove fixture");
}

#[test]
fn media_page_uses_stable_cursor_pagination() {
    let root = fixture_root();
    for sequence in 1..=3 {
        write_record(
            &root,
            sequence,
            json!({
                "global_sequence": sequence,
                "sequence": sequence,
                "kind": "video",
                "platform": "douyin",
                "title": format!("item {sequence}"),
            }),
        );
    }
    let first = read_aipp_media_page(
        &root,
        &AippMediaQuery {
            limit: Some(2),
            ..AippMediaQuery::default()
        },
    )
    .expect("first page");
    assert_eq!(first["items"][0]["global_sequence"], 3);
    assert_eq!(first["items"][1]["global_sequence"], 2);
    assert_eq!(first["next_before_sequence"], 2);

    let second = read_aipp_media_page(
        &root,
        &AippMediaQuery {
            limit: Some(2),
            before_sequence: Some(2),
            ..AippMediaQuery::default()
        },
    )
    .expect("second page");
    assert_eq!(second["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(second["items"][0]["global_sequence"], 1);
    assert_eq!(second["matching_total"], 3);
    fs::remove_dir_all(root).expect("remove fixture");
}

#[test]
fn media_page_hidden_sequences_leave_source_records_untouched() {
    let root = fixture_root();
    for sequence in 1..=3 {
        write_record(
            &root,
            sequence,
            json!({
                "global_sequence": sequence,
                "sequence": sequence,
                "kind": "video",
                "platform": "douyin",
                "title": format!("item {sequence}"),
            }),
        );
    }
    let page = read_aipp_media_page_with_hidden(
        &root,
        &AippMediaQuery::default(),
        &std::collections::BTreeSet::from([2u64]),
    )
    .expect("page without hidden collection records");
    let items = page["items"].as_array().expect("items");
    assert_eq!(items.len(), 2);
    assert_eq!(page["matching_total"], 2);
    assert_eq!(items[0]["global_sequence"], 3);
    assert_eq!(items[1]["global_sequence"], 1);
    assert!(root.join("records/000000000002.json").is_file());
    assert_eq!(
        normalize_aipp_record_sequences(&[2, 2, 3]).expect("deduped collection remove"),
        vec![2, 3]
    );
    fs::remove_dir_all(root).expect("remove fixture");
}

#[test]
fn media_page_supports_oldest_first_collection_time_pagination() {
    let root = fixture_root();
    for sequence in 1..=3 {
        write_record(
            &root,
            sequence,
            json!({
                "global_sequence": sequence,
                "sequence": sequence,
                "kind": "video",
                "platform": "douyin",
                "title": format!("item {sequence}"),
                "discovered_at": format!("2026-09-07T00:00:0{sequence}Z"),
            }),
        );
    }
    let first = read_aipp_media_page(
        &root,
        &AippMediaQuery {
            limit: Some(2),
            sort_order: Some("oldest".to_string()),
            ..AippMediaQuery::default()
        },
    )
    .expect("oldest first page");
    assert_eq!(first["sort_order"], "oldest");
    assert_eq!(first["items"][0]["global_sequence"], 1);
    assert_eq!(first["items"][1]["global_sequence"], 2);
    assert_eq!(first["next_cursor_sequence"], 2);

    let second = read_aipp_media_page(
        &root,
        &AippMediaQuery {
            limit: Some(2),
            cursor_sequence: Some(2),
            sort_order: Some("oldest".to_string()),
            ..AippMediaQuery::default()
        },
    )
    .expect("oldest second page");
    assert_eq!(second["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(second["items"][0]["global_sequence"], 3);
    assert_eq!(second["next_cursor_sequence"], Value::Null);
    fs::remove_dir_all(root).expect("remove fixture");
}

#[test]
fn media_publication_is_optional_bounded_and_separate_from_collection_time() {
    let record = json!({"kind": "video", "global_sequence": 1,
        "discovered_at": "2026-09-09T00:00:00Z", "published_at": "2026-09-07",
        "publication_text": "2 days ago"});
    let item = aipp_media_item(&record).expect("valid record");
    assert_eq!(item["published_at"], "2026-09-07");
    assert_eq!(item["publication_text"], "2 days ago");
    assert_eq!(item["discovered_at"], "2026-09-09T00:00:00Z");
    let old = aipp_media_item(&json!({"kind": "image", "global_sequence": 2,
        "discovered_at": "2026-09-09T00:00:00Z"}))
    .expect("old record");
    assert_eq!(old["published_at"], Value::Null);
    assert_eq!(old["publication_text"], Value::Null);
    let bounded = aipp_media_item(&json!({"kind": "video", "global_sequence": 3,
        "published_at": 123, "publication_text": "x".repeat(1000)}))
    .expect("bounded record");
    assert_eq!(bounded["published_at"], Value::Null);
    assert!(bounded["publication_text"].as_str().unwrap_or("").len() <= 128);
}

#[test]
fn media_page_rejects_unknown_sort_order() {
    let root = fixture_root();
    let error = read_aipp_media_page(
        &root,
        &AippMediaQuery {
            sort_order: Some("random".to_string()),
            ..AippMediaQuery::default()
        },
    )
    .expect_err("unknown sort order must fail");
    assert_eq!(error, "aipp_media_sort_order_invalid");
    fs::remove_dir_all(root).expect("remove fixture");
}

#[test]
fn preview_resolution_stays_inside_skill_exports() {
    let root = fixture_root();
    fs::write(root.join("exports/video_covers/safe.png"), b"png").expect("preview");
    write_record(
        &root,
        1,
        json!({
            "global_sequence": 1,
            "kind": "video",
            "cover_screenshot_path": "video_covers/safe.png",
        }),
    );
    let (path, media_type) = resolve_aipp_preview(&root, 1).expect("safe preview");
    assert!(path.ends_with("video_covers/safe.png"));
    assert_eq!(media_type, "image/png");

    fs::write(root.join("exports/images/note.webp"), b"webp").expect("image preview");
    write_record(
        &root,
        2,
        json!({
            "global_sequence": 2,
            "kind": "image",
            "image_screenshot_path": "images/note.webp",
        }),
    );
    let (path, media_type) = resolve_aipp_preview(&root, 2).expect("image preview");
    assert!(path.ends_with("images/note.webp"));
    assert_eq!(media_type, "image/webp");

    fs::write(
        root.join("records/000000000003.json"),
        vec![b'x'; AIPP_MEDIA_RECORD_MAX_BYTES as usize + 1],
    )
    .expect("oversized preview record");
    assert_eq!(
        resolve_aipp_preview(&root, 3).expect_err("oversized record rejected before allocation"),
        "aipp_preview_record_invalid"
    );

    write_record(
        &root,
        2,
        json!({
            "global_sequence": 2,
            "kind": "video",
            "cover_screenshot_path": "../state.json",
        }),
    );
    assert_eq!(
        resolve_aipp_preview(&root, 2).expect_err("traversal rejected"),
        "aipp_preview_path_invalid"
    );
    fs::remove_dir_all(root).expect("remove fixture");
}

#[test]
fn sandbox_bundle_assets_are_confined_to_the_declared_package_root() {
    let root = std::env::temp_dir().join(format!("aipp-bundle-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(root.join("aipp")).expect("bundle root");
    fs::write(root.join("aipp/index.html"), b"<!doctype html>").expect("entrypoint");
    fs::write(root.join("outside.txt"), b"private").expect("outside fixture");
    let raw = include_str!("../../../../../optional_skills/media_discovery/skill.toml")
        .replace("renderer = \"collection_feed_v1\"", "renderer = \"sandbox_bundle_v1\"")
        .replace(
            "data_contract = \"media_collection_v1\"",
            "data_contract = \"capability_bridge_v1\"",
        )
        .replace(
            "icon = \"gallery_vertical_end\"",
            "asset_root = \"aipp\"\nentrypoint = \"aipp/index.html\"\nbridge_capabilities = [\"media_discovery.status\"]\nicon = \"gallery_vertical_end\"",
        );
    let manifest = skill_sdk::PackageManifest::from_toml_str(&raw).expect("sandbox manifest");
    let active = ActiveAippPackage {
        aipp: manifest.aipp.clone().expect("Ai APP declaration"),
        manifest,
        package_root: root.clone(),
        admission_binding: None,
    };

    let (path, content_type) =
        resolve_aipp_bundle_asset(&active, "aipp/index.html").expect("safe asset");
    assert!(path.ends_with("aipp/index.html"));
    assert_eq!(content_type, "text/html; charset=utf-8");
    assert_eq!(
        resolve_aipp_bundle_asset(&active, "aipp/../outside.txt")
            .expect_err("traversal must be rejected"),
        "aipp_bundle_path_invalid"
    );
    assert_eq!(
        resolve_aipp_bundle_asset(&active, "outside.txt")
            .expect_err("paths outside asset_root must be rejected"),
        "aipp_bundle_path_invalid"
    );
    fs::remove_dir_all(root).expect("remove fixture");
}

#[test]
fn sandbox_bundle_headers_confine_code_and_browser_features() {
    let mut html = axum::response::Response::new(axum::body::Body::empty());
    apply_aipp_bundle_headers(&mut html, "text/html; charset=utf-8");
    assert_eq!(
        html.headers()
            .get(axum::http::header::CONTENT_SECURITY_POLICY)
            .and_then(|value| value.to_str().ok()),
        Some(AIPP_BUNDLE_CSP)
    );
    assert_eq!(
        html.headers()
            .get(axum::http::header::REFERRER_POLICY)
            .and_then(|value| value.to_str().ok()),
        Some("no-referrer")
    );
    assert!(html
        .headers()
        .get(axum::http::HeaderName::from_static("permissions-policy"))
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("microphone=()")));

    let mut script = axum::response::Response::new(axum::body::Body::empty());
    apply_aipp_bundle_headers(&mut script, "text/javascript; charset=utf-8");
    assert!(script
        .headers()
        .get(axum::http::header::CONTENT_SECURITY_POLICY)
        .is_none());
    assert_eq!(
        script
            .headers()
            .get(axum::http::header::X_CONTENT_TYPE_OPTIONS)
            .and_then(|value| value.to_str().ok()),
        Some("nosniff")
    );
}

#[test]
fn personal_activity_excludes_distributed_work_but_keeps_auditable_tasks() {
    let db = task_activity_db();
    for id in ["personal", "distributed", "legacy-distributed"] {
        insert_task_activity(&db, id, "ui", "succeeded", "fixture", "fixture.run", false);
    }
    db.execute("UPDATE tasks SET payload_json=?1 WHERE task_id='distributed'",
        [json!({"_task_source": "distributed_work", "args": {"share": "https://media.example.test/item"}}).to_string()]).unwrap();
    db.execute("UPDATE tasks SET idempotency_key='nni-capability:fixture:1' WHERE task_id='legacy-distributed'", []).unwrap();
    let page =
        read_aipp_task_activity_page(&db, "fixture", "all", 0, &[], &AippMediaQuery::default())
            .unwrap();
    assert_eq!(page["total_item_count"], 1);
    assert_eq!(page["items"][0]["task_id"], "personal");
    assert_eq!(
        db.query_row("SELECT count(*) FROM tasks", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        3
    );
}

#[test]
fn aipp_removal_requires_eligible_download_records_before_touching_files() {
    let db = task_activity_db();
    for (task, channel, status, skill) in [
        ("batch", "wechat", "succeeded", "collection"),
        ("active", "wechat", "running", "collection"),
        ("collection-only", "wechat", "succeeded", "collection"),
        ("other-app", "wechat", "succeeded", "another"),
        ("other-channel", "ui", "succeeded", "collection"),
        ("distributed", "wechat", "succeeded", "collection"),
    ] {
        insert_task_activity(&db, task, channel, status, skill, "fixture.run", false);
    }
    db.execute(
        r#"UPDATE tasks SET result_json = json_set(result_json, '$.extra.collection_download', json('{"schema_version":1}')) WHERE task_id != 'collection-only'"#,
        [],
    ).unwrap();
    db.execute(
        "UPDATE tasks SET payload_json = json_set(payload_json, '$._task_source', 'distributed_work') WHERE task_id = 'distributed'",
        [],
    ).unwrap();
    let targets = |ids: &[&str], delete_files| {
        let ids = ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
        collect_aipp_removal_tasks(&db, "collection", &ids, true, true, delete_files)
    };
    let files = targets(&["batch"], true).unwrap();
    assert_eq!(files[0].0, "batch");
    assert!(files[0].1["artifacts"].is_array());
    assert_eq!(targets(&["active"], false).unwrap()[0].1, json!({}));
    assert!(matches!(
        targets(&["batch", "active"], true),
        Err(AippRemovalError::ActiveTask)
    ));
    for id in [
        "collection-only",
        "other-app",
        "other-channel",
        "distributed",
    ] {
        assert!(matches!(
            targets(&["batch", id], true),
            Err(AippRemovalError::UnknownTask)
        ));
    }
}

#[test]
fn aipp_removal_preserves_shared_previews_and_collection_source_records() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let records = root.join("records");
    let exports = root.join("exports");
    fs::create_dir_all(&records).unwrap();
    fs::create_dir_all(exports.join("video_covers")).unwrap();
    fs::create_dir_all(exports.join("images")).unwrap();
    let own = "video_covers/own.png";
    let shared = "images/shared.png";
    let excluded = "images/../keep.png";
    for path in [own, shared, excluded] {
        fs::write(exports.join(path), "fixture").unwrap();
    }
    for (sequence, cover, image) in [(1, own, shared), (2, excluded, shared)] {
        fs::write(
            records.join(format!("{sequence:012}.json")),
            json!({
                "global_sequence": sequence,
                "cover_screenshot_path": cover,
                "image_screenshot_path": image,
            })
            .to_string(),
        )
        .unwrap();
    }
    assert_eq!(remove_aipp_collection_previews(root, &[1]).unwrap(), 1);
    assert!(!exports.join(own).exists());
    assert!(exports.join(shared).is_file());
    assert!(exports.join(excluded).is_file());
    assert!(records.join("000000000001.json").is_file());
    assert_eq!(remove_aipp_collection_previews(root, &[1]).unwrap(), 0);
    assert_eq!(remove_aipp_collection_previews(root, &[1, 2]).unwrap(), 1);
    assert!(!exports.join(shared).exists());
    assert!(exports.join(excluded).is_file());
}
