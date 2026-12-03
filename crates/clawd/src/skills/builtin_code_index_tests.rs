use std::fs;

use serde_json::json;

use super::*;

struct TempRepo {
    path: PathBuf,
}

impl TempRepo {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("agent-runtime-code-index-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(path.join("src")).expect("create temp source");
        fs::write(
            path.join("src/lib.rs"),
            r#"
pub struct Worker;

impl Worker {
    pub fn execute(&self) -> usize {
        helper()
    }
}

fn helper() -> usize {
    7
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_executes() {
        assert_eq!(Worker.execute(), helper());
    }
}
"#,
        )
        .expect("write source");
        Self { path }
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn execute_json(repo: &TempRepo, args: Value) -> Value {
    let text = execute(
        &repo.path,
        &args,
        &HostFilesystemPolicy::without_private_authority(),
        ToolSandboxBackend::Auto,
    )
    .expect("execute code index");
    serde_json::from_str(&text).expect("machine json")
}

fn relative_file_snapshot(root: &Path) -> Vec<String> {
    fn visit(root: &Path, current: &Path, files: &mut Vec<String>) {
        let mut entries = fs::read_dir(current)
            .expect("read snapshot directory")
            .collect::<Result<Vec<_>, _>>()
            .expect("read snapshot entries");
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            if entry.file_type().expect("snapshot file type").is_dir() {
                visit(root, &path, files);
            } else {
                files.push(
                    path.strip_prefix(root)
                        .expect("snapshot path under root")
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }

    let mut files = Vec::new();
    visit(root, root, &mut files);
    files
}

#[test]
fn observe_only_query_builds_fresh_ephemeral_index_without_workspace_writes() {
    let repo = TempRepo::new();
    let before = relative_file_snapshot(&repo.path);

    let result = execute_json(
        &repo,
        json!({"action": "find_definitions", "symbol": "helper"}),
    );

    assert_eq!(result["data"]["definitions"][0]["name"], "helper");
    assert_eq!(relative_file_snapshot(&repo.path), before);
    assert!(!repo.path.join(".agent-runtime").exists());
}

#[cfg(unix)]
#[test]
fn unreadable_nested_directory_does_not_abort_repository_indexing() {
    use std::os::unix::fs::PermissionsExt;

    let repo = TempRepo::new();
    let unreadable = repo.path.join("private-source");
    fs::create_dir_all(&unreadable).expect("create unreadable fixture");
    fs::write(unreadable.join("hidden.rs"), "pub fn hidden() {}\n")
        .expect("write unreadable fixture");
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000))
        .expect("make fixture unreadable");

    let read_is_denied = fs::read_dir(&unreadable).is_err();
    let result = execute_json(
        &repo,
        json!({"action": "find_definitions", "symbol": "helper"}),
    );

    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o700))
        .expect("restore fixture permissions");
    assert_eq!(result["data"]["definitions"][0]["name"], "helper");
    if read_is_denied {
        assert_eq!(result["summary"]["skipped_files"], 1);
        assert_eq!(result["summary"]["scan_complete"], false);
    }
}

#[test]
fn refresh_is_incremental_and_indexes_rust_symbols_references_and_tests() {
    let repo = TempRepo::new();
    let first = execute_json(&repo, json!({"action": "refresh"}));
    assert_eq!(first["summary"]["file_count"], 1);
    assert!(first["summary"]["symbol_count"].as_u64().unwrap_or(0) >= 4);
    assert_eq!(first["summary"]["test_count"], 1);
    assert_eq!(first["summary"]["parsed_files"], 1);

    let second = execute_json(&repo, json!({"action": "refresh"}));
    assert_eq!(second["summary"]["reused_files"], 1);
    assert_eq!(second["summary"]["parsed_files"], 0);
    assert!(repo
        .path
        .join(".agent-runtime/index/repository-v1.json")
        .is_file());
}

#[test]
fn definitions_and_references_return_machine_range_handles() {
    let repo = TempRepo::new();
    let definitions = execute_json(
        &repo,
        json!({"action": "find_definitions", "symbol": "helper"}),
    );
    assert_eq!(definitions["data"]["definitions"][0]["name"], "helper");
    assert_eq!(
        definitions["data"]["definitions"][0]["range_handle"]["read_capability"],
        "filesystem.read_text_range"
    );

    let references = execute_json(
        &repo,
        json!({"action": "find_references", "symbol": "helper"}),
    );
    assert!(
        references["data"]["references"]
            .as_array()
            .is_some_and(|items| items.len() >= 2),
        "{references}"
    );
}

#[test]
fn retrieve_context_uses_structured_symbols_and_bounded_source_ranges() {
    let repo = TempRepo::new();
    let result = execute_json(
        &repo,
        json!({
            "action": "retrieve_context",
            "symbols": ["execute"],
            "context_lines": 1
        }),
    );
    let snippet = &result["data"]["snippets"][0];
    assert_eq!(snippet["symbol"], "execute");
    assert!(snippet["excerpt"]
        .as_str()
        .is_some_and(|excerpt| excerpt.contains("pub fn execute")));
    assert_eq!(
        snippet["range_handle"]["read_capability"],
        "filesystem.read_text_range"
    );
    assert!(snippet["content_sha256"]
        .as_str()
        .is_some_and(|value| value.starts_with("sha256:")));
    assert_eq!(snippet["freshness"], "refreshed_this_call");
}

#[test]
fn changed_impact_connects_changed_definitions_to_dependent_test_files() {
    let repo = TempRepo::new();
    fs::create_dir_all(repo.path.join("tests")).expect("create tests");
    fs::write(
        repo.path.join("tests/integration.rs"),
        r#"
use demo::Worker;

#[test]
fn integration_worker() {
    let _ = Worker.execute();
}
"#,
    )
    .expect("write integration test");
    let result = execute_json(
        &repo,
        json!({
            "action": "changed_impact",
            "paths": ["src/lib.rs"]
        }),
    );
    assert!(result["data"]["dependent_files"]
        .as_array()
        .is_some_and(|paths| paths.iter().any(|path| path == "tests/integration.rs")));
    assert!(result["data"]["impacted_tests"]
        .as_array()
        .is_some_and(|tests| tests
            .iter()
            .any(|test| test["name"] == "integration_worker")));
}

#[test]
fn workspace_traversal_is_rejected_as_machine_error() {
    let repo = TempRepo::new();
    let error = execute(
        &repo.path,
        &json!({"action": "retrieve_context", "paths": ["../outside.rs"]}),
        &HostFilesystemPolicy::without_private_authority(),
        ToolSandboxBackend::Auto,
    )
    .expect_err("traversal must fail");
    assert_eq!(error.code, "path_outside_workspace");
}

#[test]
fn symbol_results_expose_stable_cursor_pages() {
    let repo = TempRepo::new();
    fs::write(
        repo.path.join("src/more.rs"),
        "pub fn helper() -> usize { 9 }\n",
    )
    .expect("write second helper");

    let first = execute_json(
        &repo,
        json!({
            "action": "search_symbols",
            "query": "helper",
            "max_results": 1,
            "cursor": 0
        }),
    );
    assert_eq!(first["page"]["total_count"], 2);
    assert_eq!(first["page"]["returned_count"], 1);
    assert_eq!(first["page"]["has_more"], true);
    assert_eq!(first["truncated"], true);
    let cursor = first["page"]["next_cursor"].as_u64().unwrap();
    let first_path = first["data"]["definitions"][0]["path"]
        .as_str()
        .unwrap()
        .to_string();

    let second = execute_json(
        &repo,
        json!({
            "action": "search_symbols",
            "query": "helper",
            "max_results": 1,
            "cursor": cursor
        }),
    );
    assert_eq!(second["page"]["cursor"], cursor);
    assert_eq!(second["page"]["has_more"], false);
    assert_ne!(second["data"]["definitions"][0]["path"], first_path);
}

#[test]
fn index_summary_exposes_parsed_language_and_explicit_fallback_coverage() {
    let repo = TempRepo::new();
    fs::write(
        repo.path.join("src/helper.py"),
        "def helper():\n    return 1\n",
    )
    .expect("write Python source");
    fs::write(repo.path.join("src/main.go"), "package main\n").unwrap();

    let refreshed = execute_json(&repo, json!({"action": "refresh"}));
    assert_eq!(refreshed["summary"]["scan_complete"], true);
    assert_eq!(refreshed["summary"]["scan_truncated"], false);
    assert_eq!(refreshed["summary"]["fallback_file_count"], 1);
    assert_eq!(refreshed["summary"]["parse_status_counts"]["file_only"], 1);
    assert!(refreshed["summary"]["generated_at"].as_u64().unwrap() > 0);
    assert_eq!(
        refreshed["summary"]["index_backend"],
        "syn_tree_sitter_with_file_fallback"
    );
    assert_eq!(refreshed["summary"]["parse_status_counts"]["parsed"], 2);
    assert_eq!(
        refreshed["summary"]["completeness_scope"],
        "source_file_scan"
    );
    assert_eq!(refreshed["summary"]["symbol_coverage_complete"], false);
}

#[test]
fn parser_revision_invalidates_file_only_cache_without_changing_public_schema() {
    let repo = TempRepo::new();
    fs::write(
        repo.path.join("src/helper.py"),
        "def python_helper():\n    return 1\n",
    )
    .unwrap();
    execute_json(&repo, json!({"action": "refresh"}));
    let cache = repo.path.join(INDEX_RELATIVE_PATH);
    let mut old: Value = serde_json::from_slice(&fs::read(&cache).unwrap()).unwrap();
    old.as_object_mut().unwrap().remove("parser_revision");
    old["files"]["src/helper.py"]["symbols"] = json!([]);
    fs::write(&cache, serde_json::to_vec(&old).unwrap()).unwrap();
    let result = execute_json(
        &repo,
        json!({"action": "find_definitions", "symbol": "python_helper"}),
    );
    assert_eq!(result["schema_version"], 1);
    assert_eq!(
        result["data"]["definitions"][0]["source"],
        "tree_sitter_ast"
    );
    assert_eq!(result["summary"]["reused_files"], 0);
    fs::write(
        repo.path.join("src/helper.py"),
        "def renamed_helper():\n    return 2\n",
    )
    .unwrap();
    let result = execute_json(
        &repo,
        json!({"action": "find_definitions", "symbol": "renamed_helper"}),
    );
    assert_eq!(result["data"]["definitions"].as_array().unwrap().len(), 1);
}

#[test]
fn node_and_typescript_module_extensions_share_real_parser_support() {
    let repo = TempRepo::new();
    for extension in ["mjs", "cjs", "mts", "cts"] {
        fs::write(
            repo.path.join(format!("src/module.{extension}")),
            "function module_helper(value) { return value; }\n",
        )
        .unwrap();
    }
    let result = execute_json(
        &repo,
        json!({"action":"find_definitions", "symbol":"module_helper"}),
    );
    assert_eq!(result["data"]["definitions"].as_array().unwrap().len(), 4);
    assert!(result["data"]["definitions"]
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["source"] == "tree_sitter_ast"));
}

#[test]
fn oversized_source_context_returns_a_narrow_read_handle_instead_of_loading_all_bytes() {
    let repo = TempRepo::new();
    fs::write(
        repo.path.join("src/large.rs"),
        format!(
            "pub fn large() {{}}\n//{}",
            "x".repeat(MAX_SOURCE_BYTES as usize)
        ),
    )
    .unwrap();
    let error = execute(
        &repo.path,
        &json!({"action":"retrieve_context", "symbols":["large"]}),
        &HostFilesystemPolicy::without_private_authority(),
        ToolSandboxBackend::Auto,
    )
    .unwrap_err();
    assert_eq!(error.code, "source_budget_exceeded");
    assert_eq!(
        error.extra.unwrap()["range_handle"]["read_capability"],
        "filesystem.read_text_range"
    );
}

#[cfg(unix)]
#[test]
fn source_range_does_not_follow_a_link_substituted_after_indexing() {
    let repo = TempRepo::new();
    let outside = TempRepo::new();
    let (index, _) = refresh_index(
        &repo.path,
        10,
        None,
        false,
        &HostFilesystemPolicy::without_private_authority(),
    )
    .unwrap();
    let definition = index.files["src/lib.rs"].symbols[0].clone();
    let source = repo.path.join("src/lib.rs");
    fs::remove_file(&source).unwrap();
    std::os::unix::fs::symlink(outside.path.join("src/lib.rs"), &source).unwrap();
    assert_eq!(
        context_snippet(
            &repo.path,
            "src/lib.rs",
            &definition,
            0,
            &HostFilesystemPolicy::without_private_authority()
        )
        .unwrap_err()
        .code,
        "source_read_failed"
    );
}

#[cfg(unix)]
#[test]
fn index_cache_symlink_cannot_overwrite_external_files() {
    let repo = TempRepo::new();
    let outside = TempRepo::new();
    let victim = outside.path.join("secret");
    fs::write(&victim, "unchanged").unwrap();
    let index = repo.path.join(INDEX_RELATIVE_PATH);
    fs::create_dir_all(index.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&victim, &index).unwrap();
    let error = execute(
        &repo.path,
        &json!({"action":"refresh"}),
        &HostFilesystemPolicy::without_private_authority(),
        ToolSandboxBackend::Auto,
    )
    .unwrap_err();
    assert_eq!(error.code, "index_write_failed");
    assert_eq!(fs::read_to_string(victim).unwrap(), "unchanged");
}

#[cfg(unix)]
#[test]
fn git_query_clears_undeclared_values_and_preserves_raw_whitelisted_values() {
    use std::os::unix::ffi::OsStringExt;
    const CHILD: &str = "AGENT_INDEX_ENV_CHILD";
    const SECRET: &str = "AGENT_INDEX_UNDECLARED";
    if std::env::var_os(CHILD).is_none() {
        let test = concat!(
            module_path!(),
            "::git_query_clears_undeclared_values_and_preserves_raw_whitelisted_values"
        );
        let test = test.split_once("::").unwrap().1;
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([test, "--exact", "--nocapture"])
            .env(CHILD, "1")
            .env(SECRET, "owned-not-a-credential")
            .env("TZ", std::ffi::OsString::from_vec(b"raw-\xff".to_vec()))
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let repo = TempRepo::new();
    let output = git_observation::prepare_query(
        &repo.path,
        &HostFilesystemPolicy::without_private_authority(),
        ToolSandboxBackend::Auto,
        &[],
        &[],
    )
    .unwrap()
    .0
    .args([
        "-c",
        "alias.probe=!printf '%s\\n' \"${AGENT_INDEX_UNDECLARED-unset}\"; printf '%s' \"$TZ\"",
        "probe",
    ])
    .output()
    .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"unset\nraw-\xff");
}

#[test]
fn git_query_failures_are_incomplete_evidence_not_proof_of_no_changes() {
    let repo = TempRepo::new();
    let result = execute_json(&repo, json!({"action":"changed_impact"}));
    assert_eq!(result["data"]["changed_paths"], json!([]));
    assert_eq!(result["data"]["changed_paths_complete"], false);
    assert_eq!(result["data"]["git_query_failures"], 2);
}

#[test]
fn git_query_never_falls_back_to_direct_execution_when_the_backend_is_unavailable() {
    let repo = TempRepo::new();
    let error = execute(
        &repo.path,
        &json!({"action":"changed_impact"}),
        &HostFilesystemPolicy::without_private_authority(),
        ToolSandboxBackend::RemoteContainer,
    )
    .unwrap_err();
    assert_eq!(error.code, "sandbox_unavailable");
}

#[test]
fn max_file_budget_is_reported_as_incomplete_index_evidence() {
    let repo = TempRepo::new();
    let exact = execute_json(&repo, json!({"action": "refresh", "max_files": 1}));
    assert_eq!(exact["summary"]["scan_complete"], true);
    assert_eq!(exact["summary"]["scan_truncated"], false);

    fs::write(repo.path.join("src/more.rs"), "pub fn more() {}\n").expect("write more source");

    let refreshed = execute_json(&repo, json!({"action": "refresh", "max_files": 1}));
    assert_eq!(refreshed["summary"]["file_count"], 1);
    assert_eq!(refreshed["summary"]["scan_complete"], false);
    assert_eq!(refreshed["summary"]["scan_truncated"], true);
    assert_eq!(refreshed["summary"]["complete"], false);
    let continuation = refreshed["summary"]["continuation"]["token"]
        .as_str()
        .expect("opaque scan continuation");
    let completed = execute_json(
        &repo,
        json!({
            "action": "refresh",
            "max_files": 1,
            "scan_continuation": continuation
        }),
    );
    assert_eq!(completed["summary"]["file_count"], 2);
    assert_eq!(completed["summary"]["scan_complete"], true);
    assert_eq!(completed["summary"]["scan_start"], 1);
    assert_eq!(completed["summary"]["scan_end"], 2);
    assert!(completed["summary"]["continuation"].is_null());
}

#[test]
fn code_queries_scope_same_named_symbols_and_tests_by_path_components() {
    let repo = TempRepo::new();
    fs::create_dir_all(repo.path.join("src_extra")).expect("create sibling source");
    fs::copy(
        repo.path.join("src/lib.rs"),
        repo.path.join("src_extra/lib.rs"),
    )
    .expect("copy source with identical symbol names");

    for (args, items) in [
        (
            json!({"action":"search_symbols","query":"execute","path":"src"}),
            "definitions",
        ),
        (
            json!({"action":"find_definitions","symbol":"execute","path":"src/lib.rs"}),
            "definitions",
        ),
        (
            json!({"action":"find_references","symbol":"helper","path":"src"}),
            "references",
        ),
        (
            json!({"action":"retrieve_context","symbols":"execute","path":"src"}),
            "snippets",
        ),
        (json!({"action":"list_tests","path":"src"}), "tests"),
    ] {
        let result = execute_json(&repo, args);
        let matches = result["data"][items].as_array().expect("candidate list");
        assert!(!matches.is_empty(), "{result}");
        assert!(
            matches.iter().all(|item| item["path"] == "src/lib.rs"),
            "{result}"
        );
    }
}
