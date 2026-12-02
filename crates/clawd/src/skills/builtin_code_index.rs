use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use crate::runtime::host_filesystem::HostFilesystemPolicy;
use claw_core::config::ToolSandboxBackend;

use proc_macro2::{Span, TokenStream, TokenTree};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map as JsonMap, Value};
use sha2::{Digest, Sha256};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};

#[path = "builtin_code_index/git_observation.rs"]
mod git_observation;
#[path = "builtin_code_index/language_parsers.rs"]
mod language_parsers;
#[path = "builtin_code_index/large_rust_source.rs"]
mod large_rust_source;

const INDEX_SCHEMA_VERSION: u32 = 1;
const PARSER_REVISION: u32 = 2;
const INDEX_RELATIVE_PATH: &str = ".agent-runtime/index/repository-v1.json";
const MAX_SOURCE_BYTES: u64 = 2 * 1024 * 1024;
const DEFAULT_MAX_FILES: usize = 20_000;
const HARD_MAX_FILES: usize = 50_000;
const DEFAULT_MAX_RESULTS: usize = 40;
const HARD_MAX_RESULTS: usize = 200;
const DEFAULT_CONTEXT_LINES: usize = 2;
const MAX_CONTEXT_LINES: usize = 20;
const MAX_SNIPPET_BYTES: usize = 24 * 1024;

static INDEX_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

#[derive(Debug)]
pub(super) struct CodeIndexError {
    pub(super) code: &'static str,
    pub(super) detail: String,
    pub(super) extra: Option<Value>,
}

impl CodeIndexError {
    fn new(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
            extra: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RepositoryIndex {
    schema_version: u32,
    #[serde(default)]
    parser_revision: u32,
    #[serde(default)]
    generated_at: u64,
    #[serde(default)]
    scan_complete: bool,
    files: BTreeMap<String, IndexedFile>,
}

impl Default for RepositoryIndex {
    fn default() -> Self {
        Self {
            schema_version: INDEX_SCHEMA_VERSION,
            parser_revision: PARSER_REVISION,
            generated_at: 0,
            scan_complete: false,
            files: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct IndexedFile {
    language: String,
    size_bytes: u64,
    modified_ns: u64,
    sha256: String,
    parse_status: String,
    symbols: Vec<SymbolDefinition>,
    references: Vec<SymbolReference>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct SymbolDefinition {
    name: String,
    qualified_name: String,
    kind: String,
    line: usize,
    end_line: usize,
    visibility: String,
    is_test: bool,
    #[serde(default)]
    source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
struct SymbolReference {
    name: String,
    line: usize,
    kind: String,
    #[serde(default)]
    scope: String,
}

#[derive(Debug, Default)]
struct RefreshStats {
    scanned_files: usize,
    parsed_files: usize,
    reused_files: usize,
    removed_files: usize,
    skipped_files: usize,
    policy_excluded_entries: usize,
    cache_rejected_files: usize,
    scan_truncated: bool,
    total_candidates: usize,
    scan_start: usize,
    scan_end: usize,
    scan_snapshot_sha256: String,
    next_continuation: Option<String>,
    refreshed_at: u64,
}

#[derive(Debug, Clone)]
struct SourceCandidate {
    path: PathBuf,
    relative_path: String,
    language: &'static str,
    size_bytes: u64,
    modified_ns: u64,
}

pub(super) fn execute(
    workspace_root: &Path,
    args: &Value,
    filesystem: &HostFilesystemPolicy,
    backend: ToolSandboxBackend,
) -> Result<String, CodeIndexError> {
    let object = args
        .as_object()
        .ok_or_else(|| CodeIndexError::new("invalid_args", "code_index.args_not_object"))?;
    let action = required_machine_string(object, "action")?;
    let max_files = bounded_usize(
        object.get("max_files"),
        DEFAULT_MAX_FILES,
        1,
        HARD_MAX_FILES,
    )?;
    let scan_continuation = optional_machine_string(object, "scan_continuation");
    if matches!(action, "retrieve_context" | "changed_impact") {
        for path in machine_paths(object.get("paths"))?.unwrap_or_default() {
            if let Err(error) =
                filesystem.open_file(Some(workspace_root), &workspace_root.join(path))
            {
                if HostFilesystemPolicy::is_private_access_denied(&error) {
                    return Err(CodeIndexError::new(
                        "host_private_directory_access_denied",
                        "code_index.private_source_denied",
                    ));
                }
            }
        }
    }

    let lock = INDEX_LOCK.get_or_init(|| Mutex::new(()));
    let _guard = lock
        .lock()
        .map_err(|_| CodeIndexError::new("index_lock_failed", "code_index.index_lock_failed"))?;
    // Query capabilities are declared observe-only. They may reuse a persisted
    // index as an incremental input, but only the explicit refresh action is
    // allowed to update the workspace cache.
    let persist = action == "refresh";
    let (index, refresh) = refresh_index(
        workspace_root,
        max_files,
        scan_continuation,
        persist,
        filesystem,
    )?;
    let result = match action {
        "refresh" => json!({
            "schema_version": INDEX_SCHEMA_VERSION,
            "kind": "repository_index",
            "action": action,
            "status_code": "ok",
            "summary": index_summary(&index, &refresh),
        }),
        "search_symbols" => search_symbols(&index, object, &refresh)?,
        "find_definitions" => find_definitions(&index, object, &refresh)?,
        "find_references" => find_references(&index, object, &refresh)?,
        "list_tests" => list_tests(&index, object, &refresh)?,
        "changed_impact" => changed_impact(
            workspace_root,
            &index,
            object,
            &refresh,
            filesystem,
            backend,
        )?,
        "retrieve_context" => {
            retrieve_context(workspace_root, &index, object, &refresh, filesystem)?
        }
        _ => {
            return Err(CodeIndexError::new(
                "unsupported_action",
                format!("code_index.unsupported_action action={action}"),
            ))
        }
    };
    serde_json::to_string(&result)
        .map_err(|error| CodeIndexError::new("serialize_failed", error.to_string()))
}

fn refresh_index(
    workspace_root: &Path,
    max_files: usize,
    scan_continuation: Option<&str>,
    persist: bool,
    filesystem: &HostFilesystemPolicy,
) -> Result<(RepositoryIndex, RefreshStats), CodeIndexError> {
    let index_path = workspace_root.join(INDEX_RELATIVE_PATH);
    let mut previous = load_index(workspace_root, &index_path, filesystem)?;
    let mut stats = RefreshStats {
        refreshed_at: crate::now_ts_u64(),
        ..RefreshStats::default()
    };
    // A cache is historical evidence, never current filesystem authorization.
    previous.files.retain(|path, _| {
        let admissible_path =
            normalize_relative_path(path).is_ok_and(|normalized| normalized == *path);
        let result = admissible_path
            .then(|| filesystem.open_file(Some(workspace_root), &workspace_root.join(path)));
        if result.as_ref().is_some_and(Result::is_ok) {
            return true;
        }
        stats.cache_rejected_files += 1;
        stats.removed_files += 1;
        if let Some(Err(error)) = result {
            if HostFilesystemPolicy::is_private_access_denied(&error) {
                stats.policy_excluded_entries += 1;
            }
            if error.kind() != std::io::ErrorKind::NotFound {
                stats.skipped_files += 1;
            }
        }
        false
    });
    let candidates = collect_source_candidates(workspace_root, filesystem, &mut stats)?;
    let scan_snapshot_sha256 = source_candidate_snapshot(workspace_root, &candidates);
    let scan_start = decode_scan_continuation(scan_continuation, &scan_snapshot_sha256)?;
    if scan_start > candidates.len() {
        return Err(CodeIndexError::new(
            "invalid_continuation",
            "code_index.scan_continuation_offset_invalid",
        ));
    }
    let scan_end = scan_start.saturating_add(max_files).min(candidates.len());
    let scan_truncated = scan_end < candidates.len();
    let scan_complete = !scan_truncated && stats.skipped_files == 0;
    stats.scan_truncated = scan_truncated;
    stats.total_candidates = candidates.len();
    stats.scan_start = scan_start;
    stats.scan_end = scan_end;
    stats.scan_snapshot_sha256 = scan_snapshot_sha256.clone();
    stats.next_continuation =
        scan_truncated.then(|| encode_scan_continuation(&scan_snapshot_sha256, scan_end));
    let mut files = previous.files.clone();

    for candidate in &candidates[scan_start..scan_end] {
        stats.scanned_files += 1;
        if let Some(existing) = previous.files.get(&candidate.relative_path) {
            if existing.size_bytes == candidate.size_bytes
                && existing.modified_ns == candidate.modified_ns
            {
                files.insert(candidate.relative_path.clone(), existing.clone());
                stats.reused_files += 1;
                continue;
            }
        }
        let indexed = index_source_file(workspace_root, candidate, filesystem)?;
        if indexed.parse_status == "parsed" {
            stats.parsed_files += 1;
        } else {
            stats.skipped_files += 1;
        }
        files.insert(candidate.relative_path.clone(), indexed);
    }
    if scan_complete {
        let current_paths = candidates
            .iter()
            .map(|candidate| candidate.relative_path.as_str())
            .collect::<BTreeSet<_>>();
        let stale_paths = files
            .keys()
            .filter(|path| !current_paths.contains(path.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        stats.removed_files += stale_paths.len();
        for path in stale_paths {
            files.remove(&path);
        }
    }
    let index = RepositoryIndex {
        schema_version: INDEX_SCHEMA_VERSION,
        parser_revision: PARSER_REVISION,
        generated_at: stats.refreshed_at,
        scan_complete,
        files,
    };
    if persist {
        persist_index(workspace_root, &index_path, &index, filesystem)?;
    }
    Ok((index, stats))
}

fn load_index(
    workspace_root: &Path,
    path: &Path,
    filesystem: &HostFilesystemPolicy,
) -> Result<RepositoryIndex, CodeIndexError> {
    let file = match filesystem.open_file(Some(workspace_root), path) {
        Ok((file, _)) => file,
        Err(error) if HostFilesystemPolicy::is_private_access_denied(&error) => {
            return Err(CodeIndexError::new(
                "host_private_directory_access_denied",
                "code_index.private_cache_denied",
            ));
        }
        Err(_) => return Ok(RepositoryIndex::default()),
    };
    let mut bytes = Vec::new();
    if file
        .take(128 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() > 128 * 1024 * 1024
    {
        return Ok(RepositoryIndex::default());
    }
    let Ok(index) = serde_json::from_slice::<RepositoryIndex>(&bytes) else {
        return Ok(RepositoryIndex::default());
    };
    if index.schema_version != INDEX_SCHEMA_VERSION || index.parser_revision != PARSER_REVISION {
        return Ok(RepositoryIndex::default());
    }
    Ok(index)
}

fn persist_index(
    workspace_root: &Path,
    path: &Path,
    index: &RepositoryIndex,
    filesystem: &HostFilesystemPolicy,
) -> Result<(), CodeIndexError> {
    let bytes = serde_json::to_vec(index)
        .map_err(|error| CodeIndexError::new("serialize_failed", error.to_string()))?;
    filesystem
        .atomic_write_file(workspace_root, path, &bytes)
        .map_err(|error| CodeIndexError::new("index_write_failed", error.to_string()))
}

fn collect_source_candidates(
    workspace_root: &Path,
    filesystem: &HostFilesystemPolicy,
    stats: &mut RefreshStats,
) -> Result<Vec<SourceCandidate>, CodeIndexError> {
    let mut candidates = Vec::new();
    let mut stack = vec![workspace_root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let handle = match filesystem.open_directory(Some(workspace_root), &directory) {
            Ok(handle) => handle,
            Err(error)
                if directory != workspace_root
                    && HostFilesystemPolicy::is_private_access_denied(&error) =>
            {
                stats.policy_excluded_entries += 1;
                stats.skipped_files += 1;
                continue;
            }
            Err(_) if directory != workspace_root => {
                stats.skipped_files += 1;
                continue;
            }
            Err(error) => {
                return Err(CodeIndexError::new(
                    "repository_read_failed",
                    error.to_string(),
                ))
            }
        };
        let entries = match handle.entries() {
            Ok(entries) => entries,
            Err(_) if directory != workspace_root => {
                stats.skipped_files += 1;
                continue;
            }
            Err(error) => {
                return Err(CodeIndexError::new(
                    "repository_read_failed",
                    error.to_string(),
                ))
            }
        };
        for entry in entries {
            let file_type = entry.file_type;
            if file_type == rustix::fs::FileType::Symlink {
                continue;
            };
            let path = directory.join(&entry.name);
            if file_type == rustix::fs::FileType::Directory {
                if !excluded_directory(entry.name.to_string_lossy().as_ref()) {
                    stack.push(path);
                }
                continue;
            }
            if file_type != rustix::fs::FileType::RegularFile {
                continue;
            }
            let Some(language) = source_language(&path) else {
                continue;
            };
            let Some(size_bytes) = entry.size_bytes else {
                stats.skipped_files += 1;
                continue;
            };
            let relative_path = relative_workspace_path(workspace_root, &path)?;
            candidates.push(SourceCandidate {
                path,
                relative_path,
                language,
                size_bytes,
                modified_ns: entry.modified_ns,
            });
        }
    }
    candidates.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    Ok(candidates)
}

fn source_candidate_snapshot(workspace_root: &Path, candidates: &[SourceCandidate]) -> String {
    let mut digest = Sha256::new();
    digest.update(workspace_root.to_string_lossy().as_bytes());
    for candidate in candidates {
        digest.update([0]);
        digest.update(candidate.relative_path.as_bytes());
        digest.update(candidate.size_bytes.to_le_bytes());
        digest.update(candidate.modified_ns.to_le_bytes());
    }
    format!("sha256:{:x}", digest.finalize())
}

fn encode_scan_continuation(snapshot_sha256: &str, offset: usize) -> String {
    format!("code_index_scan_v1:{offset}:{snapshot_sha256}")
}

fn decode_scan_continuation(
    continuation: Option<&str>,
    snapshot_sha256: &str,
) -> Result<usize, CodeIndexError> {
    let Some(continuation) = continuation else {
        return Ok(0);
    };
    let mut parts = continuation.splitn(3, ':');
    if parts.next() != Some("code_index_scan_v1") {
        return Err(CodeIndexError::new(
            "invalid_continuation",
            "code_index.scan_continuation_invalid",
        ));
    }
    let offset = parts
        .next()
        .and_then(|value| value.parse::<usize>().ok())
        .ok_or_else(|| {
            CodeIndexError::new(
                "invalid_continuation",
                "code_index.scan_continuation_invalid",
            )
        })?;
    let encoded_snapshot = parts.next().unwrap_or_default();
    if encoded_snapshot != snapshot_sha256 || offset == 0 {
        return Err(CodeIndexError::new(
            "stale_snapshot",
            "code_index.scan_snapshot_changed",
        ));
    }
    Ok(offset)
}

fn excluded_directory(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".agent-runtime"
            | "target"
            | "node_modules"
            | "dist"
            | "build"
            | "vendor"
            | "__pycache__"
    )
}

fn source_language(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "rs" => Some("rust"),
        "py" => Some("python"),
        "js" | "jsx" | "mjs" | "cjs" => Some("javascript"),
        "ts" | "tsx" | "mts" | "cts" => Some("typescript"),
        "go" => Some("go"),
        "java" => Some("java"),
        "c" | "h" => Some("c"),
        "cc" | "cpp" | "cxx" | "hpp" => Some("cpp"),
        _ => None,
    }
}

fn index_source_file(
    workspace_root: &Path,
    candidate: &SourceCandidate,
    filesystem: &HostFilesystemPolicy,
) -> Result<IndexedFile, CodeIndexError> {
    if candidate.language == "rust" && candidate.size_bytes > MAX_SOURCE_BYTES {
        return index_large_rust_source(workspace_root, candidate, filesystem);
    }
    let mut source_file = filesystem
        .open_file(Some(workspace_root), &candidate.path)
        .map_err(|error| CodeIndexError::new("source_read_failed", error.to_string()))?
        .0;
    let mut bytes = Vec::new();
    (&mut source_file)
        .take(MAX_SOURCE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| CodeIndexError::new("source_read_failed", error.to_string()))?;
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    let mut indexed = IndexedFile {
        language: candidate.language.to_string(),
        size_bytes: candidate.size_bytes,
        modified_ns: candidate.modified_ns,
        sha256,
        parse_status: "file_only".to_string(),
        symbols: Vec::new(),
        references: Vec::new(),
    };
    if bytes.len() as u64 > MAX_SOURCE_BYTES {
        indexed.parse_status = "source_budget_exceeded".to_string();
        let mut digest = Sha256::new();
        digest.update(&bytes);
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let read = source_file
                .read(&mut buffer)
                .map_err(|error| CodeIndexError::new("source_read_failed", error.to_string()))?;
            if read == 0 {
                break;
            }
            digest.update(&buffer[..read]);
        }
        indexed.sha256 = format!("{:x}", digest.finalize());
        return Ok(indexed);
    }
    let Ok(source) = std::str::from_utf8(&bytes) else {
        indexed.parse_status = "invalid_utf8".to_string();
        return Ok(indexed);
    };
    if candidate.language != "rust" {
        if let Some(parsed) = language_parsers::parse(source, &candidate.path, candidate.language) {
            indexed.parse_status = parsed.status.to_string();
            indexed.symbols = parsed.symbols;
            indexed.references = parsed.references;
        }
        return Ok(indexed);
    }
    let Ok(syntax) = syn::parse_file(source) else {
        indexed.parse_status = "parse_failed".to_string();
        return Ok(indexed);
    };
    let mut collector = RustSymbolCollector::default();
    collector.visit_file(&syntax);
    collector.finish();
    indexed.parse_status = "parsed".to_string();
    indexed.symbols = collector.symbols;
    indexed.references = collector.references;
    Ok(indexed)
}

fn index_large_rust_source(
    workspace_root: &Path,
    candidate: &SourceCandidate,
    filesystem: &HostFilesystemPolicy,
) -> Result<IndexedFile, CodeIndexError> {
    let file = filesystem
        .open_file(Some(workspace_root), &candidate.path)
        .map_err(|error| CodeIndexError::new("source_read_failed", error.to_string()))?
        .0;
    let scanned = large_rust_source::scan(file)
        .map_err(|error| CodeIndexError::new("source_read_failed", error.to_string()))?;
    Ok(IndexedFile {
        language: candidate.language.to_string(),
        size_bytes: candidate.size_bytes,
        modified_ns: candidate.modified_ns,
        sha256: scanned.sha256,
        parse_status: scanned.status.to_string(),
        symbols: scanned.symbols,
        references: Vec::new(),
    })
}

fn rust_definition_from_line(line: &str) -> Option<(&'static str, String)> {
    let trimmed = line.trim_start();
    for (keyword, kind) in [
        ("fn ", "function"),
        ("struct ", "struct"),
        ("enum ", "enum"),
        ("trait ", "trait"),
        ("type ", "type"),
        ("const ", "const"),
        ("static ", "static"),
        ("mod ", "module"),
    ] {
        let Some(position) = trimmed.find(keyword) else {
            continue;
        };
        let before = &trimmed[..position];
        if !before.is_empty()
            && !before
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '(' | ')' | ' '))
        {
            continue;
        }
        let name = trimmed[position + keyword.len()..]
            .chars()
            .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
            .collect::<String>();
        if !name.is_empty() {
            return Some((kind, name));
        }
    }
    None
}

#[derive(Default)]
struct RustSymbolCollector {
    scope: Vec<String>,
    symbols: Vec<SymbolDefinition>,
    references: Vec<SymbolReference>,
}

impl RustSymbolCollector {
    fn record_definition(
        &mut self,
        name: &str,
        kind: &str,
        span: Span,
        visibility: &syn::Visibility,
        is_test: bool,
    ) {
        let start = span.start().line.max(1);
        let end = span.end().line.max(start);
        let qualified_name = if self.scope.is_empty() {
            name.to_string()
        } else {
            format!("{}::{name}", self.scope.join("::"))
        };
        self.symbols.push(SymbolDefinition {
            name: name.to_string(),
            qualified_name,
            kind: kind.to_string(),
            line: start,
            end_line: end,
            visibility: visibility_token(visibility).to_string(),
            is_test,
            source: "syn_ast".to_string(),
        });
    }

    fn record_reference(&mut self, name: &str, span: Span, kind: &str) {
        if name.is_empty() {
            return;
        }
        self.references.push(SymbolReference {
            name: name.to_string(),
            line: span.start().line.max(1),
            kind: kind.to_string(),
            scope: self.scope.join("::"),
        });
    }

    fn finish(&mut self) {
        self.symbols.sort_by(|left, right| {
            left.line
                .cmp(&right.line)
                .then_with(|| left.qualified_name.cmp(&right.qualified_name))
        });
        self.symbols.dedup();
        let definitions = self
            .symbols
            .iter()
            .map(|symbol| (symbol.name.clone(), symbol.line))
            .collect::<BTreeSet<_>>();
        self.references
            .retain(|reference| !definitions.contains(&(reference.name.clone(), reference.line)));
        self.references.sort();
        self.references.dedup();
    }

    fn record_token_stream_references(&mut self, stream: &TokenStream) {
        for token in stream.clone() {
            match token {
                TokenTree::Ident(ident) => {
                    self.record_reference(&ident.to_string(), ident.span(), "macro_token")
                }
                TokenTree::Group(group) => self.record_token_stream_references(&group.stream()),
                TokenTree::Punct(_) | TokenTree::Literal(_) => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for RustSymbolCollector {
    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        let name = item.sig.ident.to_string();
        self.record_definition(
            &name,
            "function",
            item.span(),
            &item.vis,
            has_test_attribute(&item.attrs),
        );
        self.scope.push(name);
        visit::visit_item_fn(self, item);
        self.scope.pop();
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        let name = item.ident.to_string();
        self.record_definition(&name, "module", item.span(), &item.vis, false);
        self.scope.push(name);
        visit::visit_item_mod(self, item);
        self.scope.pop();
    }

    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        self.record_definition(
            &item.ident.to_string(),
            "struct",
            item.span(),
            &item.vis,
            false,
        );
        visit::visit_item_struct(self, item);
    }

    fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
        self.record_definition(
            &item.ident.to_string(),
            "enum",
            item.span(),
            &item.vis,
            false,
        );
        visit::visit_item_enum(self, item);
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        let name = item.ident.to_string();
        self.record_definition(&name, "trait", item.span(), &item.vis, false);
        self.scope.push(name);
        visit::visit_item_trait(self, item);
        self.scope.pop();
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        let container = type_name(&item.self_ty).unwrap_or_else(|| "impl".to_string());
        self.scope.push(container);
        visit::visit_item_impl(self, item);
        self.scope.pop();
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        let name = item.sig.ident.to_string();
        self.record_definition(
            &name,
            "method",
            item.span(),
            &item.vis,
            has_test_attribute(&item.attrs),
        );
        self.scope.push(name);
        visit::visit_impl_item_fn(self, item);
        self.scope.pop();
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        let inherited = syn::Visibility::Inherited;
        self.record_definition(
            &item.sig.ident.to_string(),
            "trait_method",
            item.span(),
            &inherited,
            false,
        );
        visit::visit_trait_item_fn(self, item);
    }

    fn visit_item_const(&mut self, item: &'ast syn::ItemConst) {
        self.record_definition(
            &item.ident.to_string(),
            "const",
            item.span(),
            &item.vis,
            false,
        );
        visit::visit_item_const(self, item);
    }

    fn visit_item_static(&mut self, item: &'ast syn::ItemStatic) {
        self.record_definition(
            &item.ident.to_string(),
            "static",
            item.span(),
            &item.vis,
            false,
        );
        visit::visit_item_static(self, item);
    }

    fn visit_item_type(&mut self, item: &'ast syn::ItemType) {
        self.record_definition(
            &item.ident.to_string(),
            "type",
            item.span(),
            &item.vis,
            false,
        );
        visit::visit_item_type(self, item);
    }

    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        if let Some(ident) = item.ident.as_ref() {
            let inherited = syn::Visibility::Inherited;
            self.record_definition(&ident.to_string(), "macro", item.span(), &inherited, false);
        }
        visit::visit_item_macro(self, item);
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        for segment in &path.segments {
            self.record_reference(&segment.ident.to_string(), segment.ident.span(), "path");
        }
        visit::visit_path(self, path);
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        self.record_reference(&call.method.to_string(), call.method.span(), "method_call");
        visit::visit_expr_method_call(self, call);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.record_token_stream_references(&mac.tokens);
        visit::visit_macro(self, mac);
    }

    fn visit_use_tree(&mut self, tree: &'ast syn::UseTree) {
        match tree {
            syn::UseTree::Path(path) => {
                self.record_reference(&path.ident.to_string(), path.ident.span(), "use")
            }
            syn::UseTree::Name(name) => {
                self.record_reference(&name.ident.to_string(), name.ident.span(), "use")
            }
            syn::UseTree::Rename(rename) => {
                self.record_reference(&rename.ident.to_string(), rename.ident.span(), "use")
            }
            syn::UseTree::Glob(_) | syn::UseTree::Group(_) => {}
        }
        visit::visit_use_tree(self, tree);
    }
}

fn has_test_attribute(attributes: &[syn::Attribute]) -> bool {
    attributes.iter().any(|attribute| {
        attribute
            .path()
            .segments
            .last()
            .map(|segment| segment.ident == "test")
            .unwrap_or(false)
    })
}

fn type_name(ty: &syn::Type) -> Option<String> {
    let syn::Type::Path(path) = ty else {
        return None;
    };
    path.path
        .segments
        .last()
        .map(|segment| segment.ident.to_string())
}

fn visibility_token(visibility: &syn::Visibility) -> &'static str {
    match visibility {
        syn::Visibility::Public(_) => "public",
        syn::Visibility::Restricted(_) => "restricted",
        syn::Visibility::Inherited => "private",
    }
}

fn search_symbols(
    index: &RepositoryIndex,
    args: &JsonMap<String, Value>,
    refresh: &RefreshStats,
) -> Result<Value, CodeIndexError> {
    let query = required_machine_string(args, "query")?;
    let mode = optional_machine_string(args, "mode").unwrap_or("exact");
    validate_search_mode(mode)?;
    let scope = code_query_path(args)?;
    let matches = all_definitions(index)
        .filter(|(path, symbol)| {
            in_code_query_path(path, scope.as_deref())
                && (symbol_matches(&symbol.name, query, mode)
                    || symbol_matches(&symbol.qualified_name, query, mode))
        })
        .map(|(path, symbol)| definition_value(path, symbol))
        .collect::<Vec<_>>();
    let (matches, page) = paginate_values(matches, args)?;
    Ok(query_result(
        "search_symbols",
        index,
        refresh,
        json!({"query": query, "mode": mode, "path": scope, "definitions": matches, "page": page}),
    ))
}

fn find_definitions(
    index: &RepositoryIndex,
    args: &JsonMap<String, Value>,
    refresh: &RefreshStats,
) -> Result<Value, CodeIndexError> {
    let symbol = required_machine_string(args, "symbol")?;
    let scope = code_query_path(args)?;
    let definitions = all_definitions(index)
        .filter(|(path, definition)| {
            in_code_query_path(path, scope.as_deref())
                && (definition.name == symbol || definition.qualified_name == symbol)
        })
        .map(|(path, definition)| definition_value(path, definition))
        .collect::<Vec<_>>();
    let (definitions, page) = paginate_values(definitions, args)?;
    Ok(query_result(
        "find_definitions",
        index,
        refresh,
        json!({"symbol": symbol, "path": scope, "definitions": definitions, "page": page}),
    ))
}

fn find_references(
    index: &RepositoryIndex,
    args: &JsonMap<String, Value>,
    refresh: &RefreshStats,
) -> Result<Value, CodeIndexError> {
    let symbol = required_machine_string(args, "symbol")?;
    let scope = code_query_path(args)?;
    let references = all_references(index)
        .filter(|(path, reference)| {
            in_code_query_path(path, scope.as_deref()) && reference.name == symbol
        })
        .map(|(path, reference)| reference_value(path, reference))
        .collect::<Vec<_>>();
    let (references, page) = paginate_values(references, args)?;
    Ok(query_result(
        "find_references",
        index,
        refresh,
        json!({"symbol": symbol, "path": scope, "references": references, "page": page}),
    ))
}

fn list_tests(
    index: &RepositoryIndex,
    args: &JsonMap<String, Value>,
    refresh: &RefreshStats,
) -> Result<Value, CodeIndexError> {
    let path_filter = code_query_path(args)?;
    let symbol_filter = optional_machine_string(args, "symbol");
    let referenced_paths = symbol_filter.map(|symbol| {
        all_references(index)
            .filter(|(_, reference)| reference.name == symbol)
            .map(|(path, _)| path.to_string())
            .collect::<BTreeSet<_>>()
    });
    let tests = all_definitions(index)
        .filter(|(path, definition)| {
            definition.is_test
                && in_code_query_path(path, path_filter.as_deref())
                && referenced_paths
                    .as_ref()
                    .map(|paths| paths.contains(*path))
                    .unwrap_or(true)
        })
        .map(|(path, definition)| definition_value(path, definition))
        .collect::<Vec<_>>();
    let (tests, page) = paginate_values(tests, args)?;
    Ok(query_result(
        "list_tests",
        index,
        refresh,
        json!({"path": path_filter, "symbol": symbol_filter, "tests": tests, "page": page}),
    ))
}

fn changed_impact(
    workspace_root: &Path,
    index: &RepositoryIndex,
    args: &JsonMap<String, Value>,
    refresh: &RefreshStats,
    filesystem: &HostFilesystemPolicy,
    backend: ToolSandboxBackend,
) -> Result<Value, CodeIndexError> {
    let (changed_paths, policy_excluded_paths, git_query_failures, uninspected_submodules) =
        match machine_paths(args.get("paths"))? {
            Some(paths) => (paths, 0, 0, 0),
            None => {
                let observation =
                    git_observation::changed_paths(workspace_root, filesystem, backend)?;
                (
                    observation.paths,
                    observation.excluded_paths,
                    observation.query_failures,
                    observation.uninspected_submodules,
                )
            }
        };
    let changed = changed_paths.iter().cloned().collect::<BTreeSet<_>>();
    let changed_symbols = all_definitions(index)
        .filter(|(path, _)| changed.contains(*path))
        .map(|(_, definition)| definition.name.clone())
        .collect::<BTreeSet<_>>();
    let all_dependent_files = all_references(index)
        .filter(|(path, reference)| {
            !changed.contains(*path) && changed_symbols.contains(&reference.name)
        })
        .map(|(path, _)| path.to_string())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let impacted_paths = changed
        .iter()
        .cloned()
        .chain(all_dependent_files.iter().cloned())
        .collect::<BTreeSet<_>>();
    let impacted_tests = all_definitions(index)
        .filter(|(path, definition)| definition.is_test && impacted_paths.contains(*path))
        .map(|(path, definition)| definition_value(path, definition))
        .collect::<Vec<_>>();
    let (dependent_files, dependent_files_page) = paginate_strings(all_dependent_files, args)?;
    let (impacted_tests, impacted_tests_page) = paginate_values(impacted_tests, args)?;
    Ok(query_result(
        "changed_impact",
        index,
        refresh,
        json!({
            "changed_paths": changed_paths,
            "changed_paths_complete": policy_excluded_paths == 0 && git_query_failures == 0 && uninspected_submodules == 0,
            "policy_excluded_paths": policy_excluded_paths,
            "git_query_failures": git_query_failures,
            "git_submodule_worktrees_uninspected": uninspected_submodules,
            "changed_paths_semantics": if args.contains_key("paths") {
                "caller_supplied"
            } else {
                "without_executable_repository_config"
            },
            "changed_symbols": changed_symbols,
            "dependent_files": dependent_files,
            "impacted_tests": impacted_tests,
            "page": dependent_files_page,
            "pages": {
                "dependent_files": dependent_files_page,
                "impacted_tests": impacted_tests_page,
            },
        }),
    ))
}

fn retrieve_context(
    workspace_root: &Path,
    index: &RepositoryIndex,
    args: &JsonMap<String, Value>,
    refresh: &RefreshStats,
    filesystem: &HostFilesystemPolicy,
) -> Result<Value, CodeIndexError> {
    let symbols = machine_strings(args.get("symbols"))?.unwrap_or_default();
    let paths = machine_paths(args.get("paths"))?.unwrap_or_default();
    if symbols.is_empty() && paths.is_empty() {
        return Err(CodeIndexError::new(
            "missing_required",
            "code_index.retrieve_context_requires_symbols_or_paths",
        ));
    }
    let mode = optional_machine_string(args, "mode").unwrap_or("exact");
    validate_search_mode(mode)?;
    let context_lines = bounded_usize(
        args.get("context_lines"),
        DEFAULT_CONTEXT_LINES,
        0,
        MAX_CONTEXT_LINES,
    )?;
    let scope = code_query_path(args)?;
    let path_set = paths.iter().cloned().collect::<BTreeSet<_>>();
    let selected = all_definitions(index)
        .filter(|(path, definition)| {
            in_code_query_path(path, scope.as_deref())
                && (symbols.iter().any(|symbol| {
                    symbol_matches(&definition.name, symbol, mode)
                        || symbol_matches(&definition.qualified_name, symbol, mode)
                }) || path_set.contains(*path))
        })
        .map(|(path, definition)| (path.to_string(), definition.clone()))
        .collect::<Vec<_>>();
    let (selected, page) = paginate_pairs(selected, args)?;
    let mut snippets = Vec::new();
    for (path, definition) in selected {
        snippets.push(context_snippet(
            workspace_root,
            &path,
            &definition,
            context_lines,
            filesystem,
        )?);
    }
    let selected_paths = snippets
        .iter()
        .filter_map(|snippet| snippet.get("path").and_then(Value::as_str))
        .map(str::to_string)
        .collect::<BTreeSet<_>>();
    let related_tests = all_definitions(index)
        .filter(|(path, definition)| definition.is_test && selected_paths.contains(*path))
        .map(|(path, definition)| definition_value(path, definition))
        .collect::<Vec<_>>();
    let (related_tests, related_tests_page) = paginate_values(related_tests, args)?;
    Ok(query_result(
        "retrieve_context",
        index,
        refresh,
        json!({
            "symbols": symbols,
            "paths": paths,
            "path": scope,
            "mode": mode,
            "snippets": snippets,
            "related_tests": related_tests,
            "page": page,
            "related_tests_page": related_tests_page,
        }),
    ))
}

fn context_snippet(
    workspace_root: &Path,
    relative_path: &str,
    definition: &SymbolDefinition,
    context_lines: usize,
    filesystem: &HostFilesystemPolicy,
) -> Result<Value, CodeIndexError> {
    let start_line = definition.line.saturating_sub(context_lines).max(1);
    let end_line = definition.end_line.saturating_add(context_lines);
    let path = workspace_root.join(relative_path);
    let file = filesystem
        .open_file(Some(workspace_root), &path)
        .map_err(|error| CodeIndexError::new("source_read_failed", error.to_string()))?
        .0;
    let mut bytes = Vec::new();
    file.take(MAX_SOURCE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| CodeIndexError::new("source_read_failed", error.to_string()))?;
    if bytes.len() as u64 > MAX_SOURCE_BYTES {
        return Err(CodeIndexError {
            code: "source_budget_exceeded",
            detail: "code_index.use_source_range_for_large_file".to_string(),
            extra: Some(json!({"range_handle": {"path": relative_path,
                "start_line": start_line, "end_line": end_line,
                "read_capability": "filesystem.read_text_range"}})),
        });
    }
    let source = std::str::from_utf8(&bytes)
        .map_err(|_| CodeIndexError::new("invalid_utf8", "code_index.invalid_utf8"))?;
    let content_sha256 = format!("sha256:{:x}", Sha256::digest(source.as_bytes()));
    let excerpt = source
        .lines()
        .skip(start_line.saturating_sub(1))
        .take(end_line.saturating_sub(start_line).saturating_add(1))
        .collect::<Vec<_>>()
        .join("\n");
    let excerpt = if excerpt.len() > MAX_SNIPPET_BYTES {
        excerpt[..safe_char_boundary(&excerpt, MAX_SNIPPET_BYTES)].to_string()
    } else {
        excerpt
    };
    Ok(json!({
        "path": relative_path,
        "symbol": definition.name,
        "qualified_name": definition.qualified_name,
        "kind": definition.kind,
        "definition_line": definition.line,
        "start_line": start_line,
        "end_line": end_line,
        "excerpt": excerpt,
        "content_sha256": content_sha256,
        "source": "refreshed_repository_index",
        "freshness": "refreshed_this_call",
        "range_handle": {
            "path": relative_path,
            "start_line": start_line,
            "end_line": end_line,
            "read_capability": "filesystem.read_text_range",
        },
    }))
}

fn query_result(
    action: &str,
    index: &RepositoryIndex,
    refresh: &RefreshStats,
    data: Value,
) -> Value {
    let page = data.get("page").cloned();
    let truncated = page
        .as_ref()
        .and_then(|page| page.get("has_more"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    json!({
        "schema_version": INDEX_SCHEMA_VERSION,
        "kind": "repository_code_index",
        "action": action,
        "status_code": "ok",
        "summary": index_summary(index, refresh),
        "page": page,
        "truncated": truncated,
        "provenance": {
            "source": "agent_repository_index",
            "backend": "syn_tree_sitter_with_file_fallback",
            "reference_resolution": "syntactic_candidate",
            "index_ref": INDEX_RELATIVE_PATH,
            "generated_at": index.generated_at,
            "refreshed_at": refresh.refreshed_at,
            "scan_complete": index.scan_complete,
        },
        "data": data,
    })
}

fn index_summary(index: &RepositoryIndex, refresh: &RefreshStats) -> Value {
    let symbol_count = index
        .files
        .values()
        .map(|file| file.symbols.len())
        .sum::<usize>();
    let reference_count = index
        .files
        .values()
        .map(|file| file.references.len())
        .sum::<usize>();
    let test_count = index
        .files
        .values()
        .flat_map(|file| file.symbols.iter())
        .filter(|symbol| symbol.is_test)
        .count();
    let mut parse_status_counts = BTreeMap::<String, usize>::new();
    for file in index.files.values() {
        *parse_status_counts
            .entry(file.parse_status.clone())
            .or_default() += 1;
    }
    let fallback_file_count = index
        .files
        .values()
        .filter(|file| file.parse_status != "parsed")
        .count();
    json!({
        "file_count": index.files.len(),
        "symbol_count": symbol_count,
        "reference_count": reference_count,
        "test_count": test_count,
        "scanned_files": refresh.scanned_files,
        "parsed_files": refresh.parsed_files,
        "reused_files": refresh.reused_files,
        "removed_files": refresh.removed_files,
        "skipped_files": refresh.skipped_files,
        "policy_excluded_entries": refresh.policy_excluded_entries,
        "cache_rejected_files": refresh.cache_rejected_files,
        "scan_truncated": refresh.scan_truncated,
        "scan_complete": index.scan_complete,
        "complete": index.scan_complete,
        "completeness_scope": "source_file_scan",
        "symbol_coverage_complete": index.scan_complete && fallback_file_count == 0,
        "reference_resolution": "syntactic_candidate",
        "total_candidates": refresh.total_candidates,
        "scan_start": refresh.scan_start,
        "scan_end": refresh.scan_end,
        "scan_snapshot_sha256": refresh.scan_snapshot_sha256,
        "continuation": refresh.next_continuation.as_ref().map(|token| json!({
            "kind": "opaque",
            "token": token,
            "reason_code": "repository_scan_shard_complete",
        })),
        "generated_at": index.generated_at,
        "refreshed_at": refresh.refreshed_at,
        "index_source": "agent_repository_index",
        "index_backend": "syn_tree_sitter_with_file_fallback",
        "parser_revision": PARSER_REVISION,
        "parsed_languages": ["rust", "python", "javascript", "typescript"],
        "fallback_file_count": fallback_file_count,
        "parse_status_counts": parse_status_counts,
        "index_ref": INDEX_RELATIVE_PATH,
    })
}

fn all_definitions(index: &RepositoryIndex) -> impl Iterator<Item = (&str, &SymbolDefinition)> {
    index.files.iter().flat_map(|(path, file)| {
        file.symbols
            .iter()
            .map(move |symbol| (path.as_str(), symbol))
    })
}

fn all_references(index: &RepositoryIndex) -> impl Iterator<Item = (&str, &SymbolReference)> {
    index.files.iter().flat_map(|(path, file)| {
        file.references
            .iter()
            .map(move |reference| (path.as_str(), reference))
    })
}

fn definition_value(path: &str, definition: &SymbolDefinition) -> Value {
    json!({
        "path": path,
        "name": definition.name,
        "qualified_name": definition.qualified_name,
        "kind": definition.kind,
        "line": definition.line,
        "end_line": definition.end_line,
        "visibility": definition.visibility,
        "is_test": definition.is_test,
        "source": definition.source,
        "freshness": "refreshed_this_call",
        "range_handle": {
            "path": path,
            "start_line": definition.line,
            "end_line": definition.end_line,
            "read_capability": "filesystem.read_text_range",
        },
    })
}

fn reference_value(path: &str, reference: &SymbolReference) -> Value {
    json!({
        "path": path,
        "name": reference.name,
        "line": reference.line,
        "kind": reference.kind,
        "scope": reference.scope,
        "resolution": "syntactic_candidate",
        "source": symbol_backend(path),
        "freshness": "refreshed_this_call",
        "range_handle": {
            "path": path,
            "start_line": reference.line,
            "end_line": reference.line,
            "read_capability": "filesystem.read_text_range",
        },
    })
}

fn symbol_backend(path: &str) -> &'static str {
    if source_language(Path::new(path)) == Some("rust") {
        "syn_ast"
    } else {
        "tree_sitter_ast"
    }
}

fn symbol_matches(value: &str, query: &str, mode: &str) -> bool {
    match mode {
        "exact" => value == query,
        "prefix" => value.starts_with(query),
        "contains" => value.contains(query),
        _ => false,
    }
}

fn code_query_path(args: &JsonMap<String, Value>) -> Result<Option<String>, CodeIndexError> {
    optional_machine_string(args, "path")
        .map(normalize_relative_path)
        .transpose()
}

fn in_code_query_path(path: &str, scope: Option<&str>) -> bool {
    scope.is_none_or(|scope| Path::new(path).starts_with(scope))
}

fn validate_search_mode(mode: &str) -> Result<(), CodeIndexError> {
    if matches!(mode, "exact" | "prefix" | "contains") {
        Ok(())
    } else {
        Err(CodeIndexError::new(
            "invalid_search_mode",
            format!("code_index.invalid_search_mode mode={mode}"),
        ))
    }
}

fn result_limit(args: &JsonMap<String, Value>) -> Result<usize, CodeIndexError> {
    bounded_usize(
        args.get("max_results"),
        DEFAULT_MAX_RESULTS,
        1,
        HARD_MAX_RESULTS,
    )
}

fn paginate_values(
    values: Vec<Value>,
    args: &JsonMap<String, Value>,
) -> Result<(Vec<Value>, Value), CodeIndexError> {
    paginate_items(values, args)
}

fn paginate_strings(
    values: Vec<String>,
    args: &JsonMap<String, Value>,
) -> Result<(Vec<String>, Value), CodeIndexError> {
    paginate_items(values, args)
}

fn paginate_pairs(
    values: Vec<(String, SymbolDefinition)>,
    args: &JsonMap<String, Value>,
) -> Result<(Vec<(String, SymbolDefinition)>, Value), CodeIndexError> {
    paginate_items(values, args)
}

fn paginate_items<T>(
    values: Vec<T>,
    args: &JsonMap<String, Value>,
) -> Result<(Vec<T>, Value), CodeIndexError> {
    let limit = result_limit(args)?;
    let requested_cursor = args
        .get("cursor")
        .map(|value| {
            value
                .as_u64()
                .and_then(|value| usize::try_from(value).ok())
                .ok_or_else(|| CodeIndexError::new("invalid_args", "code_index.cursor_invalid"))
        })
        .transpose()?
        .unwrap_or(0);
    let total_count = values.len();
    let start = requested_cursor.min(total_count);
    let end = start.saturating_add(limit).min(total_count);
    let returned = end.saturating_sub(start);
    let page_values = values
        .into_iter()
        .skip(start)
        .take(returned)
        .collect::<Vec<_>>();
    Ok((
        page_values,
        json!({
            "cursor": start,
            "requested_cursor": requested_cursor,
            "start_index": start,
            "end_index": end,
            "limit": limit,
            "returned_count": returned,
            "total_count": total_count,
            "has_more": end < total_count,
            "next_cursor": (end < total_count).then_some(end),
            "previous_cursor": (start > 0).then_some(start.saturating_sub(limit)),
        }),
    ))
}

fn bounded_usize(
    value: Option<&Value>,
    default: usize,
    minimum: usize,
    maximum: usize,
) -> Result<usize, CodeIndexError> {
    let Some(value) = value else {
        return Ok(default);
    };
    let number = value
        .as_u64()
        .ok_or_else(|| CodeIndexError::new("invalid_args", "code_index.integer_required"))?;
    Ok((number as usize).clamp(minimum, maximum))
}

fn required_machine_string<'a>(
    args: &'a JsonMap<String, Value>,
    key: &str,
) -> Result<&'a str, CodeIndexError> {
    optional_machine_string(args, key).ok_or_else(|| {
        CodeIndexError::new(
            "missing_required",
            format!("code_index.missing_required key={key}"),
        )
    })
}

fn optional_machine_string<'a>(args: &'a JsonMap<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn machine_strings(value: Option<&Value>) -> Result<Option<Vec<String>>, CodeIndexError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let values = match value {
        Value::String(value) => vec![value.clone()],
        Value::Array(values) => values
            .iter()
            .map(|value| {
                value.as_str().map(str::to_string).ok_or_else(|| {
                    CodeIndexError::new("invalid_args", "code_index.string_array_required")
                })
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => {
            return Err(CodeIndexError::new(
                "invalid_args",
                "code_index.string_or_array_required",
            ))
        }
    };
    let values = values
        .into_iter()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    Ok(Some(values))
}

fn machine_paths(value: Option<&Value>) -> Result<Option<Vec<String>>, CodeIndexError> {
    let Some(values) = machine_strings(value)? else {
        return Ok(None);
    };
    values
        .into_iter()
        .map(|value| normalize_relative_path(&value))
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

fn normalize_relative_path(value: &str) -> Result<String, CodeIndexError> {
    let path = Path::new(value);
    if path.is_absolute() {
        return Err(CodeIndexError::new(
            "path_outside_workspace",
            "code_index.absolute_path_rejected",
        ));
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(CodeIndexError::new(
                    "path_outside_workspace",
                    "code_index.path_traversal_rejected",
                ))
            }
        }
    }
    Ok(normalized.to_string_lossy().into_owned())
}

fn relative_workspace_path(root: &Path, path: &Path) -> Result<String, CodeIndexError> {
    let relative = path.strip_prefix(root).map_err(|_| {
        CodeIndexError::new(
            "path_outside_workspace",
            "code_index.path_outside_workspace",
        )
    })?;
    normalize_relative_path(&relative.to_string_lossy())
}

fn safe_char_boundary(value: &str, limit: usize) -> usize {
    let mut end = limit.min(value.len());
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    end
}

#[cfg(test)]
#[path = "builtin_code_index_tests.rs"]
mod tests;
