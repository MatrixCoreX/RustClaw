use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::capability_request::{
    ArtifactContractRequest, CapabilityActionRequest, CapabilityRequestSet, ConfigEntryPointKind,
    ConfigEntryPointRequest, EvidenceContractRequest, RequestedEffect, RequestedExecutionMode,
    RuntimePermissionRequest, CAPABILITY_REQUEST_SCHEMA_VERSION,
};
use crate::platform::{normalize_arch, normalize_os, HostPlatform};
use crate::{SkillSdkError, SkillSdkResult};

pub const LEGACY_SKILL_MANIFEST_SCHEMA_VERSION: u32 = 1;
pub const SKILL_MANIFEST_SCHEMA_VERSION: u32 = 2;
pub const AGENT_JSONL_PROTOCOL: &str = "agent-jsonl-v1";
pub const AIPP_SCHEMA_VERSION: u32 = 1;

#[path = "aipp_workbench.rs"]
mod aipp_workbench;
pub use aipp_workbench::{AippWorkbench, AippWorkbenchField, AippWorkbenchFormat};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildAdapter {
    Cargo,
    Python,
    Node,
    Go,
    Prebuilt,
    GenericProcess,
    HttpJson,
}

impl BuildAdapter {
    pub fn as_token(self) -> &'static str {
        match self {
            Self::Cargo => "cargo",
            Self::Python => "python",
            Self::Node => "node",
            Self::Go => "go",
            Self::Prebuilt => "prebuilt",
            Self::GenericProcess => "generic_process",
            Self::HttpJson => "http_json",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LauncherKind {
    Native,
    Python,
    Node,
    Java,
    Dotnet,
    Process,
    HttpJson,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildNetworkPolicy {
    Deny,
    ApprovalRequired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveFormat {
    Zip,
    TarGz,
}

impl Default for BuildNetworkPolicy {
    fn default() -> Self {
        Self::Deny
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxProfile {
    Required,
    ReadOnly,
    WorkspaceWrite,
    Networked,
}

impl Default for SandboxProfile {
    fn default() -> Self {
        Self::Required
    }
}

/// Requested process lifecycle. This is only an optimization hint; the host
/// still checks the admitted capability set before allowing process reuse.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionProfile {
    #[default]
    PerRequest,
    StatelessReadonly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageManifest {
    pub schema_version: u32,
    pub package: PackageMetadata,
    pub registry: RegistryReference,
    pub build: BuildSpec,
    #[serde(default)]
    pub install: InstallSpec,
    pub run: RunSpec,
    pub security: SecuritySpec,
    #[serde(default)]
    pub storage: StorageSpec,
    #[serde(default)]
    pub lifecycle: LifecycleSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_request: Option<CapabilityRequestSet>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aipp: Option<AippSpec>,
}

/// Optional visual companion bundled with a skill package. Reviewed host
/// renderers remain available for common views. Sandboxed bundles are served
/// from the exact admitted package and can only call explicitly declared
/// capabilities through the host bridge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AippSpec {
    pub schema_version: u32,
    pub renderer: String,
    pub data_contract: String,
    pub icon: String,
    pub default_locale: String,
    pub titles: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub descriptions: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bridge_capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_channel_scope: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edition_action_refs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_controls: Option<AippAccountControls>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workbench: Option<AippWorkbench>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AippAccountControls {
    pub schema_version: u32,
    pub status_capability: String,
    pub logout_capability: String,
}

/// Host-owned installation prerequisites. Package authors may declare what is
/// needed, but the host resolves the dependency IDs and decides whether it is
/// allowed to install them. No command or package-manager string is accepted
/// from a skill manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct InstallSpec {
    #[serde(default)]
    pub host_dependencies: Vec<String>,
    /// Host-resolved, skill-private runtime resources such as local model
    /// snapshots. Manifests name catalog IDs only; they never provide a URL or
    /// installer command.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runtime_assets: Vec<String>,
    #[serde(default)]
    pub resources: InstallResourceRequirements,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct InstallResourceRequirements {
    #[serde(default, skip_serializing_if = "is_zero")]
    pub min_memory_mb: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub min_free_disk_mb: u64,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageMetadata {
    pub name: String,
    pub version: String,
    pub description: String,
    pub protocol: String,
    pub supported_os: Vec<String>,
    pub supported_arch: Vec<String>,
    pub license: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryReference {
    pub name: String,
    #[serde(default = "registry_policy_source")]
    pub capability_policy_source: String,
}

fn registry_policy_source() -> String {
    "registry".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildSpec {
    pub adapter: BuildAdapter,
    #[serde(default = "current_dir")]
    pub source_root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lockfile: Option<String>,
    #[serde(default)]
    pub network: BuildNetworkPolicy,
    #[serde(default)]
    pub lifecycle_scripts: bool,
    #[serde(default)]
    pub artifacts: Vec<PlatformArtifact>,
    /// Explicit package-owned runtime data, copied without executing build hooks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runtime_files: Vec<RuntimeFile>,
    #[serde(default)]
    pub options: BTreeMap<String, String>,
}

fn current_dir() -> String {
    ".".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeFile {
    pub source: String,
    pub destination: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformArtifact {
    pub os: String,
    pub arch: String,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default)]
    pub executable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<ArchiveFormat>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunSpec {
    pub launcher: LauncherKind,
    pub entrypoint: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "working_directory_root")]
    pub working_directory: String,
    #[serde(default = "default_timeout_seconds")]
    pub timeout_seconds: u64,
    #[serde(default)]
    pub environment_allowlist: Vec<String>,
    #[serde(default = "empty_object")]
    pub smoke_args: serde_json::Value,
    /// Opts this package into versioned, machine-only progress records before
    /// its final protocol response. Missing means the legacy one-result-line
    /// contract.
    #[serde(default, skip_serializing_if = "is_false")]
    pub progress_frames: bool,
    #[serde(default, skip_serializing_if = "is_per_request_execution")]
    pub execution_profile: ExecutionProfile,
}

fn working_directory_root() -> String {
    ".".to_string()
}

fn default_timeout_seconds() -> u64 {
    30
}

fn empty_object() -> serde_json::Value {
    serde_json::Value::Object(serde_json::Map::new())
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_per_request_execution(value: &ExecutionProfile) -> bool {
    *value == ExecutionProfile::PerRequest
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecuritySpec {
    #[serde(default = "registry_policy_source")]
    pub capability_policy_source: String,
    #[serde(default)]
    pub sandbox: SandboxProfile,
    #[serde(default)]
    pub runtime_network: bool,
    #[serde(default)]
    pub inherit_credentials: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StorageSpec {
    pub kind: String,
    pub schema_version: u32,
    pub migration_owner: String,
}

impl Default for StorageSpec {
    fn default() -> Self {
        Self {
            kind: "none".to_string(),
            schema_version: 1,
            migration_owner: "none".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct LifecycleSpec {
    #[serde(default)]
    pub config_files: Vec<String>,
    #[serde(default)]
    pub preserve_data_on_uninstall: bool,
    #[serde(default = "replace_update_strategy")]
    pub update_strategy: String,
}

fn replace_update_strategy() -> String {
    "atomic_replace".to_string()
}

impl AippSpec {
    fn validate(&self) -> SkillSdkResult<()> {
        if self.schema_version != AIPP_SCHEMA_VERSION {
            return Err(SkillSdkError::new(
                "manifest_aipp_schema_unsupported",
                format!("schema_version={}", self.schema_version),
            ));
        }
        let editions = self.data_contract == "owned_skill_editions_v1";
        if editions == self.edition_action_refs.is_empty()
            || self.edition_action_refs.iter().collect::<BTreeSet<_>>().len() != self.edition_action_refs.len()
            || self.edition_action_refs.len() > 32
            || self.edition_action_refs.iter().any(|name| !valid_aipp_capability_name(name))
        {
            return Err(SkillSdkError::new("manifest_aipp_edition_actions_invalid",
                "edition views require a bounded set of action references"));
        }
        match (self.renderer.as_str(), self.data_contract.as_str()) {
            ("workbench_v1", "owned_workbench_jobs_v1") => {
                if self.workbench.is_none() || self.asset_root.is_some() || self.entrypoint.is_some()
                    || !self.bridge_capabilities.is_empty() || self.task_channel_scope.is_some()
                    || self.account_controls.is_some()
                {
                    return Err(SkillSdkError::new("manifest_aipp_workbench_invalid", "workbench requires a host form"));
                }
            }
            ("collection_feed_v1", "media_collection_v1") | ("schedule_history_v1", "owned_schedule_runs_v1") | ("edition_list_v1", "owned_skill_editions_v1") => {
                if self.asset_root.is_some()
                    || self.entrypoint.is_some()
                    || !self.bridge_capabilities.is_empty()
                    || self.task_channel_scope.is_some()
                {
                    return Err(SkillSdkError::new(
                        "manifest_aipp_host_renderer_fields_invalid",
                        "host renderer must not declare sandbox bundle fields",
                    ));
                }
            }
            ("task_activity_v1", "skill_task_activity_v1") => {
                if self.asset_root.is_some()
                    || self.entrypoint.is_some()
                    || !self.bridge_capabilities.is_empty()
                {
                    return Err(SkillSdkError::new(
                        "manifest_aipp_host_renderer_fields_invalid",
                        "host renderer must not declare sandbox bundle fields",
                    ));
                }
                if !matches!(
                    self.task_channel_scope.as_deref(),
                    None | Some("all" | "communication")
                ) {
                    return Err(SkillSdkError::new(
                        "manifest_aipp_task_channel_scope_invalid",
                        "task activity renderer accepts all or communication channel scope",
                    ));
                }
            }
            ("sandbox_bundle_v1", "capability_bridge_v1" | "owned_transcript_jobs_v1") => {
                if self.data_contract == "owned_transcript_jobs_v1" && !self.bridge_capabilities.is_empty() {
                    return Err(SkillSdkError::new(
                        "manifest_aipp_transcript_capabilities_invalid",
                        "transcript jobs use the host task contract",
                    ));
                }
                if self.task_channel_scope.is_some() {
                    return Err(SkillSdkError::new(
                        "manifest_aipp_task_channel_scope_invalid",
                        "sandbox bundle must not declare a task channel scope",
                    ));
                }
                let asset_root = self.asset_root.as_deref().ok_or_else(|| {
                    SkillSdkError::new("manifest_aipp_asset_root_missing", "field=aipp.asset_root")
                })?;
                let entrypoint = self.entrypoint.as_deref().ok_or_else(|| {
                    SkillSdkError::new("manifest_aipp_entrypoint_missing", "field=aipp.entrypoint")
                })?;
                validate_relative_path(asset_root, "aipp.asset_root", false)?;
                validate_relative_path(entrypoint, "aipp.entrypoint", false)?;
                if asset_root != "aipp" {
                    return Err(SkillSdkError::new(
                        "manifest_aipp_asset_root_invalid",
                        format!("expected=aipp actual={asset_root}"),
                    ));
                }
                let asset_root = Path::new(asset_root);
                let entrypoint_path = Path::new(entrypoint);
                if !entrypoint_path.starts_with(asset_root)
                    || entrypoint_path.extension().and_then(|value| value.to_str()) != Some("html")
                {
                    return Err(SkillSdkError::new(
                        "manifest_aipp_entrypoint_invalid",
                        format!(
                            "asset_root={} entrypoint={entrypoint}",
                            asset_root.display()
                        ),
                    ));
                }
                if self.bridge_capabilities.len() > 64
                    || self
                        .bridge_capabilities
                        .iter()
                        .collect::<BTreeSet<_>>()
                        .len()
                        != self.bridge_capabilities.len()
                    || self
                        .bridge_capabilities
                        .iter()
                        .any(|value| !valid_aipp_capability_name(value))
                {
                    return Err(SkillSdkError::new(
                        "manifest_aipp_bridge_capabilities_invalid",
                        "bridge capabilities must be unique canonical capability names",
                    ));
                }
            }
            _ => {
                return Err(SkillSdkError::new(
                    "manifest_aipp_contract_unsupported",
                    format!(
                        "renderer={} data_contract={}",
                        self.renderer, self.data_contract
                    ),
                ));
            }
        }
        if let Some(workbench) = &self.workbench {
            if !matches!(self.data_contract.as_str(), "owned_workbench_jobs_v1" | "skill_task_activity_v1") {
                return Err(SkillSdkError::new("manifest_aipp_workbench_invalid", "unsupported workbench parent"));
            }
            workbench.validate()?;
        }
        validate_safe_name(&self.icon, "aipp.icon")?;
        validate_locale_token(&self.default_locale, "aipp.default_locale")?;
        if self.titles.is_empty() || !self.titles.contains_key(&self.default_locale) {
            return Err(SkillSdkError::new(
                "manifest_aipp_title_missing",
                format!("default_locale={}", self.default_locale),
            ));
        }
        for (locale, title) in &self.titles {
            validate_locale_token(locale, "aipp.titles.locale")?;
            validate_aipp_copy(title, 80, "aipp.titles")?;
        }
        for (locale, description) in &self.descriptions {
            validate_locale_token(locale, "aipp.descriptions.locale")?;
            validate_aipp_copy(description, 320, "aipp.descriptions")?;
        }
        Ok(())
    }
}

fn valid_aipp_capability_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-' | b'.')
        })
}

fn validate_locale_token(value: &str, field: &str) -> SkillSdkResult<()> {
    let valid = !value.is_empty()
        && value.len() <= 35
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    if !valid {
        return Err(SkillSdkError::new(
            "manifest_aipp_locale_invalid",
            format!("field={field} value={value:?}"),
        ));
    }
    Ok(())
}

fn validate_aipp_copy(value: &str, maximum_chars: usize, field: &str) -> SkillSdkResult<()> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > maximum_chars
        || trimmed.chars().any(char::is_control)
    {
        return Err(SkillSdkError::new(
            "manifest_aipp_copy_invalid",
            format!("field={field}"),
        ));
    }
    Ok(())
}

impl PackageManifest {
    pub fn from_toml_str(raw: &str) -> SkillSdkResult<Self> {
        let manifest: Self = toml::from_str(raw).map_err(|error| {
            SkillSdkError::new("manifest_parse_failed", error.to_string()).phase("manifest")
        })?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn load(path: &Path) -> SkillSdkResult<Self> {
        let raw =
            crate::metadata_file::manifest_text(path, crate::metadata_file::LeafLinks::Follow)?;
        Self::from_toml_str(&raw)
    }

    pub(crate) fn load_installed(path: &Path) -> SkillSdkResult<Self> {
        let raw =
            crate::metadata_file::manifest_text(path, crate::metadata_file::LeafLinks::Reject)?;
        Self::from_toml_str(&raw)
    }

    pub fn to_toml_string(&self) -> SkillSdkResult<String> {
        self.validate()?;
        toml::to_string_pretty(self)
            .map_err(|error| SkillSdkError::new("manifest_encode_failed", error.to_string()))
    }

    pub fn digest(&self) -> SkillSdkResult<String> {
        self.validate()?;
        let bytes = serde_json::to_vec(self)?;
        Ok(hex::encode(Sha256::digest(bytes)))
    }

    pub fn capability_request_digest(&self) -> SkillSdkResult<String> {
        let request = self.effective_capability_request()?;
        Ok(hex::encode(Sha256::digest(serde_json::to_vec(&request)?)))
    }

    pub fn effective_capability_request(&self) -> SkillSdkResult<CapabilityRequestSet> {
        match self.schema_version {
            SKILL_MANIFEST_SCHEMA_VERSION => self.capability_request.clone().ok_or_else(|| {
                SkillSdkError::new(
                    "capability_request_missing",
                    "schema version 2 requires capability_request",
                )
            }),
            LEGACY_SKILL_MANIFEST_SCHEMA_VERSION => Ok(self.legacy_capability_request()),
            _ => Err(SkillSdkError::new(
                "manifest_schema_unsupported",
                format!("schema_version={}", self.schema_version),
            )),
        }
    }

    pub fn requested_runtime_network(&self) -> SkillSdkResult<bool> {
        Ok(self.effective_capability_request()?.permissions.network)
    }

    pub fn into_current(mut self) -> SkillSdkResult<Self> {
        if self.schema_version == LEGACY_SKILL_MANIFEST_SCHEMA_VERSION {
            self.capability_request = Some(self.legacy_capability_request());
            self.schema_version = SKILL_MANIFEST_SCHEMA_VERSION;
            self.security.runtime_network = false;
        }
        self.validate()?;
        Ok(self)
    }

    pub fn validate_for_platform(&self, platform: &HostPlatform) -> SkillSdkResult<()> {
        self.validate()?;
        if !platform.matches(&self.package.supported_os, &self.package.supported_arch) {
            return Err(SkillSdkError::new(
                "platform_unsupported",
                format!(
                    "skill={} os={} arch={}",
                    self.package.name, platform.os, platform.arch
                ),
            )
            .phase("preflight"));
        }
        Ok(())
    }

    pub fn validate(&self) -> SkillSdkResult<()> {
        if !matches!(
            self.schema_version,
            LEGACY_SKILL_MANIFEST_SCHEMA_VERSION | SKILL_MANIFEST_SCHEMA_VERSION
        ) {
            return Err(SkillSdkError::new(
                "manifest_schema_unsupported",
                format!("schema_version={}", self.schema_version),
            ));
        }
        if self.schema_version == LEGACY_SKILL_MANIFEST_SCHEMA_VERSION
            && self.install != InstallSpec::default()
        {
            return Err(SkillSdkError::new(
                "manifest_install_requires_schema_v2",
                "field=install required_schema_version=2",
            ));
        }
        if self.schema_version == LEGACY_SKILL_MANIFEST_SCHEMA_VERSION && self.aipp.is_some() {
            return Err(SkillSdkError::new(
                "manifest_aipp_requires_schema_v2",
                "field=aipp required_schema_version=2",
            ));
        }
        match self.schema_version {
            LEGACY_SKILL_MANIFEST_SCHEMA_VERSION if self.capability_request.is_some() => {
                return Err(SkillSdkError::new(
                    "capability_request_unexpected",
                    "schema version 1 is read-only compatibility and cannot declare capability_request",
                ));
            }
            SKILL_MANIFEST_SCHEMA_VERSION => {
                self.capability_request
                    .as_ref()
                    .ok_or_else(|| {
                        SkillSdkError::new(
                            "capability_request_missing",
                            "schema version 2 requires capability_request",
                        )
                    })?
                    .validate()?;
                if self.security.runtime_network {
                    return Err(SkillSdkError::new(
                        "manifest_grant_field_forbidden",
                        "schema version 2 must request network under capability_request.permissions; security.runtime_network is a legacy grant-shaped field",
                    ));
                }
            }
            _ => {}
        }
        validate_safe_name(&self.package.name, "package.name")?;
        validate_safe_name(&self.registry.name, "registry.name")?;
        if self.package.name != self.registry.name {
            return Err(SkillSdkError::new(
                "manifest_registry_name_mismatch",
                format!(
                    "package={} registry={}",
                    self.package.name, self.registry.name
                ),
            ));
        }
        if self.package.version.trim().is_empty()
            || self.package.version.contains(char::is_whitespace)
        {
            return Err(SkillSdkError::new(
                "manifest_version_invalid",
                format!("version={:?}", self.package.version),
            ));
        }
        if self.package.description.trim().is_empty() || self.package.license.trim().is_empty() {
            return Err(SkillSdkError::new(
                "manifest_metadata_missing",
                "description and license are required",
            ));
        }
        if self.package.protocol != AGENT_JSONL_PROTOCOL {
            return Err(SkillSdkError::new(
                "manifest_protocol_unsupported",
                format!("protocol={}", self.package.protocol),
            ));
        }
        validate_platform_tokens(&self.package.supported_os, normalize_os, "supported_os")?;
        validate_platform_tokens(
            &self.package.supported_arch,
            normalize_arch,
            "supported_arch",
        )?;
        validate_relative_path(&self.build.source_root, "build.source_root", true)?;
        validate_relative_path(&self.run.entrypoint, "run.entrypoint", false)?;
        validate_relative_path(&self.run.working_directory, "run.working_directory", true)?;
        if let Some(lockfile) = self.build.lockfile.as_deref() {
            validate_relative_path(lockfile, "build.lockfile", false)?;
        }
        for config in &self.lifecycle.config_files {
            validate_relative_path(config, "lifecycle.config_files", false)?;
        }
        if !matches!(self.storage.kind.as_str(), "none" | "sqlite" | "directory")
            || self.storage.schema_version == 0
        {
            return Err(SkillSdkError::new(
                "manifest_storage_invalid",
                format!(
                    "kind={} schema_version={}",
                    self.storage.kind, self.storage.schema_version
                ),
            ));
        }
        if self.storage.kind != "none" && self.storage.migration_owner != self.package.name {
            return Err(SkillSdkError::new(
                "manifest_storage_owner_invalid",
                format!(
                    "skill={} migration_owner={}",
                    self.package.name, self.storage.migration_owner
                ),
            ));
        }
        if let Some(aipp) = &self.aipp {
            aipp.validate()?;
            if let Some(controls) = &aipp.account_controls {
                let requested = self
                    .capability_request
                    .as_ref()
                    .map(|request| {
                        request
                            .capabilities
                            .iter()
                            .map(|capability| capability.name.as_str())
                            .collect::<BTreeSet<_>>()
                    })
                    .unwrap_or_default();
                let prefix = format!("{}.", self.package.name);
                if controls.schema_version != 1
                    || controls.status_capability == controls.logout_capability
                    || [&controls.status_capability, &controls.logout_capability]
                        .iter()
                        .any(|name| {
                            !valid_aipp_capability_name(name)
                                || !name.starts_with(&prefix)
                                || !requested.contains(name.as_str())
                        })
                {
                    return Err(SkillSdkError::new(
                        "manifest_aipp_account_controls_invalid",
                        "account controls require distinct owned declared capabilities",
                    ));
                }
                let actions = &self
                    .capability_request
                    .as_ref()
                    .expect("validated requested controls")
                    .capabilities;
                if !actions.iter().any(|action| {
                    action.name == controls.status_capability
                        && action.effect == RequestedEffect::Observe
                }) || !actions.iter().any(|action| {
                    action.name == controls.logout_capability
                        && action.effect == RequestedEffect::Mutate
                        && action.required.iter().any(|field| field == "confirm")
                        && action.required.iter().any(|field| field == "platform")
                }) {
                    return Err(SkillSdkError::new(
                        "manifest_aipp_account_controls_invalid",
                        "status must observe; logout must mutate and require platform/confirm",
                    ));
                }
            }
            if aipp.renderer == "sandbox_bundle_v1" {
                let requested = self
                    .capability_request
                    .as_ref()
                    .map(|request| {
                        request
                            .capabilities
                            .iter()
                            .map(|capability| capability.name.as_str())
                            .collect::<BTreeSet<_>>()
                    })
                    .unwrap_or_default();
                if let Some(undeclared) = aipp
                    .bridge_capabilities
                    .iter()
                    .find(|capability| !requested.contains(capability.as_str()))
                {
                    return Err(SkillSdkError::new(
                        "manifest_aipp_bridge_capability_undeclared",
                        format!("capability={undeclared}"),
                    ));
                }
                let package_prefix = format!("{}.", self.package.name);
                if let Some(foreign) = aipp
                    .bridge_capabilities
                    .iter()
                    .find(|capability| !capability.starts_with(&package_prefix))
                {
                    return Err(SkillSdkError::new(
                        "manifest_aipp_bridge_capability_foreign",
                        format!("skill={} capability={foreign}", self.package.name),
                    ));
                }
            }
        }
        for dependency in &self.install.host_dependencies {
            validate_safe_name(dependency, "install.host_dependencies")?;
        }
        for asset in &self.install.runtime_assets {
            validate_safe_name(asset, "install.runtime_assets")?;
        }
        if self
            .install
            .host_dependencies
            .iter()
            .collect::<BTreeSet<_>>()
            .len()
            != self.install.host_dependencies.len()
        {
            return Err(SkillSdkError::new(
                "manifest_host_dependency_duplicate",
                "field=install.host_dependencies constraint=unique",
            ));
        }
        if self
            .install
            .runtime_assets
            .iter()
            .collect::<BTreeSet<_>>()
            .len()
            != self.install.runtime_assets.len()
        {
            return Err(SkillSdkError::new(
                "manifest_runtime_asset_duplicate",
                "field=install.runtime_assets constraint=unique",
            ));
        }
        if !self.install.host_dependencies.is_empty()
            && self.build.network != BuildNetworkPolicy::ApprovalRequired
        {
            return Err(SkillSdkError::new(
                "manifest_host_dependency_network_policy_invalid",
                "install.host_dependencies requires build.network=approval_required",
            ));
        }
        if !self.install.runtime_assets.is_empty()
            && self.build.network != BuildNetworkPolicy::ApprovalRequired
        {
            return Err(SkillSdkError::new(
                "manifest_runtime_asset_network_policy_invalid",
                "install.runtime_assets requires build.network=approval_required",
            ));
        }
        if !self.install.runtime_assets.is_empty() && self.storage.kind != "directory" {
            return Err(SkillSdkError::new(
                "manifest_runtime_asset_storage_invalid",
                "install.runtime_assets requires storage.kind=directory",
            ));
        }
        if self.install.resources.min_memory_mb > 1_048_576
            || self.install.resources.min_free_disk_mb > 16_777_216
        {
            return Err(SkillSdkError::new(
                "manifest_install_resource_invalid",
                format!(
                    "min_memory_mb={} min_free_disk_mb={}",
                    self.install.resources.min_memory_mb, self.install.resources.min_free_disk_mb
                ),
            ));
        }
        if self.run.timeout_seconds == 0 || self.run.timeout_seconds > 86_400 {
            return Err(SkillSdkError::new(
                "manifest_timeout_invalid",
                format!("timeout_seconds={}", self.run.timeout_seconds),
            ));
        }
        for variable in &self.run.environment_allowlist {
            if !valid_environment_name(variable) {
                return Err(SkillSdkError::new(
                    "manifest_environment_invalid",
                    format!("variable={variable}"),
                ));
            }
        }
        if !self.run.smoke_args.is_object() {
            return Err(SkillSdkError::new(
                "manifest_smoke_args_invalid",
                "run.smoke_args must be an object",
            ));
        }
        if self.run.progress_frames && self.run.launcher == LauncherKind::HttpJson {
            return Err(SkillSdkError::new(
                "manifest_progress_frames_transport_unsupported",
                "run.progress_frames requires a process launcher",
            ));
        }
        if self.run.execution_profile == ExecutionProfile::StatelessReadonly {
            let capability_request = self.effective_capability_request()?;
            let permissions = &capability_request.permissions;
            if self.security.sandbox != SandboxProfile::ReadOnly
                || self.storage.kind != "none"
                || self.requested_runtime_network()?
                || capability_request.capabilities.iter().any(|capability| {
                    !matches!(
                        capability.effect,
                        RequestedEffect::Observe | RequestedEffect::Validate
                    )
                })
                || permissions.llm_gateway
                || permissions.filesystem_write
                || permissions.subprocess
                || permissions.package_install
                || permissions.privilege_escalation
                || permissions.external_publish
                || !permissions.credential_refs.is_empty()
            {
                return Err(SkillSdkError::new(
                    "manifest_execution_profile_unsafe",
                    "stateless_readonly requires observe/validate actions, read_only sandbox, no storage, and no privileged runtime permission requests",
                ));
            }
        }
        if self.security.inherit_credentials {
            return Err(SkillSdkError::new(
                "manifest_credential_inheritance_forbidden",
                "skills must receive scoped secret references from runtime",
            ));
        }
        if self.build.lifecycle_scripts {
            return Err(SkillSdkError::new(
                "manifest_lifecycle_scripts_forbidden",
                "dependency lifecycle scripts are not supported",
            ));
        }
        if self.registry.capability_policy_source != "registry"
            || self.security.capability_policy_source != "registry"
        {
            return Err(SkillSdkError::new(
                "manifest_policy_source_invalid",
                "capability_policy_source must be registry",
            ));
        }
        self.validate_adapter_fields()?;
        Ok(())
    }

    fn validate_adapter_fields(&self) -> SkillSdkResult<()> {
        crate::runtime_assets::validate(&self.build.runtime_files)?;
        if self.build.adapter != BuildAdapter::Cargo
            && (self.build.package.is_some() || self.build.binary.is_some())
        {
            return Err(SkillSdkError::new(
                "manifest_adapter_field_unexpected",
                format!(
                    "adapter={} fields=build.package,build.binary",
                    self.build.adapter.as_token()
                ),
            ));
        }
        if !matches!(
            self.build.adapter,
            BuildAdapter::Cargo | BuildAdapter::Python | BuildAdapter::Node | BuildAdapter::Go
        ) && self.build.lockfile.is_some()
        {
            return Err(SkillSdkError::new(
                "manifest_adapter_field_unexpected",
                format!(
                    "adapter={} field=build.lockfile",
                    self.build.adapter.as_token()
                ),
            ));
        }
        if self.build.adapter != BuildAdapter::Prebuilt && !self.build.artifacts.is_empty() {
            return Err(SkillSdkError::new(
                "manifest_adapter_field_unexpected",
                format!(
                    "adapter={} field=build.artifacts",
                    self.build.adapter.as_token()
                ),
            ));
        }
        let (allowed_options, allowed_launchers): (&[&str], &[LauncherKind]) =
            match self.build.adapter {
                BuildAdapter::Cargo => (&[], &[LauncherKind::Native, LauncherKind::Process]),
                BuildAdapter::Python => (&["python"], &[LauncherKind::Python]),
                BuildAdapter::Node => (&["node"], &[LauncherKind::Node]),
                BuildAdapter::Go => (&["main"], &[LauncherKind::Native, LauncherKind::Process]),
                BuildAdapter::Prebuilt => (&[], &[LauncherKind::Native, LauncherKind::Process]),
                BuildAdapter::GenericProcess => (
                    &[],
                    &[
                        LauncherKind::Native,
                        LauncherKind::Process,
                        LauncherKind::Java,
                        LauncherKind::Dotnet,
                    ],
                ),
                BuildAdapter::HttpJson => (&["endpoint"], &[LauncherKind::HttpJson]),
            };
        if let Some(option) = self
            .build
            .options
            .keys()
            .find(|option| !allowed_options.contains(&option.as_str()))
        {
            return Err(SkillSdkError::new(
                "manifest_adapter_option_unknown",
                format!("adapter={} option={option}", self.build.adapter.as_token()),
            ));
        }
        if !allowed_launchers.contains(&self.run.launcher) {
            return Err(SkillSdkError::new(
                "manifest_launcher_mismatch",
                format!(
                    "adapter={} launcher={:?}",
                    self.build.adapter.as_token(),
                    self.run.launcher
                ),
            ));
        }
        match self.build.adapter {
            BuildAdapter::Cargo => {
                validate_safe_name(
                    required_adapter_field(
                        &self.build.package,
                        self.build.adapter,
                        "build.package",
                    )?,
                    "build.package",
                )?;
                validate_safe_name(
                    required_adapter_field(&self.build.binary, self.build.adapter, "build.binary")?,
                    "build.binary",
                )?;
                let lockfile = required_adapter_field(
                    &self.build.lockfile,
                    self.build.adapter,
                    "build.lockfile",
                )?;
                validate_relative_path(lockfile, "build.lockfile", false)?;
            }
            BuildAdapter::Python | BuildAdapter::Node | BuildAdapter::Go => {
                let lockfile = required_adapter_field(
                    &self.build.lockfile,
                    self.build.adapter,
                    "build.lockfile",
                )?;
                validate_relative_path(lockfile, "build.lockfile", false)?;
                if self.build.adapter == BuildAdapter::Python {
                    if let Some(requirement) = self.build.options.get("python") {
                        parse_minimum_runtime_version(requirement, "build.options.python")?;
                    }
                }
                if self.build.adapter == BuildAdapter::Go {
                    let main = self
                        .build
                        .options
                        .get("main")
                        .map(String::as_str)
                        .unwrap_or(".");
                    if main.starts_with('-') {
                        return Err(SkillSdkError::new(
                            "manifest_adapter_option_unsafe",
                            format!("adapter=go option=main value={main:?}"),
                        ));
                    }
                    validate_relative_path(main, "build.options.main", true)?;
                }
            }
            BuildAdapter::Prebuilt => {
                if !Path::new(&self.run.entrypoint).starts_with("runtime") {
                    return Err(SkillSdkError::new(
                        "manifest_prebuilt_entrypoint_invalid",
                        "prebuilt entrypoint must stay under runtime/",
                    ));
                }
                if self.build.artifacts.is_empty() {
                    return Err(SkillSdkError::new(
                        "manifest_prebuilt_artifact_missing",
                        "prebuilt adapter requires at least one platform artifact",
                    ));
                }
                for artifact in &self.build.artifacts {
                    if normalize_os(&artifact.os).is_none()
                        || normalize_arch(&artifact.arch).is_none()
                    {
                        return Err(SkillSdkError::new(
                            "manifest_prebuilt_platform_invalid",
                            format!("os={} arch={}", artifact.os, artifact.arch),
                        ));
                    }
                    validate_sha256(&artifact.sha256, "build.artifacts.sha256")?;
                    match (&artifact.source_path, &artifact.url) {
                        (Some(path), None) => {
                            validate_relative_path(path, "build.artifacts.source_path", false)?
                        }
                        (None, Some(url)) if url.starts_with("https://") => {
                            if artifact.size_bytes.is_none() {
                                return Err(SkillSdkError::new(
                                    "manifest_prebuilt_size_missing",
                                    "remote prebuilt artifacts require size_bytes",
                                ));
                            }
                        }
                        _ => {
                            return Err(SkillSdkError::new(
                                "manifest_prebuilt_source_invalid",
                                "provide exactly one relative source_path or https URL",
                            ))
                        }
                    }
                }
            }
            BuildAdapter::GenericProcess => {}
            BuildAdapter::HttpJson => {
                let endpoint = self.build.options.get("endpoint").ok_or_else(|| {
                    SkillSdkError::new(
                        "manifest_adapter_field_missing",
                        "adapter=http_json field=build.options.endpoint",
                    )
                })?;
                let endpoint = reqwest::Url::parse(endpoint).map_err(|error| {
                    SkillSdkError::new("manifest_http_endpoint_invalid", error.to_string())
                })?;
                if endpoint.scheme() != "https"
                    || endpoint.host_str().is_none()
                    || !endpoint.username().is_empty()
                    || endpoint.password().is_some()
                    || self.build.network != BuildNetworkPolicy::ApprovalRequired
                    || !self.requested_runtime_network()?
                {
                    return Err(SkillSdkError::new(
                        "manifest_http_endpoint_invalid",
                        "http_json requires credential-free HTTPS, build.network=approval_required, and runtime_network=true",
                    ));
                }
            }
        }
        Ok(())
    }

    fn legacy_capability_request(&self) -> CapabilityRequestSet {
        let filesystem_write = matches!(
            self.security.sandbox,
            SandboxProfile::WorkspaceWrite | SandboxProfile::Networked
        );
        CapabilityRequestSet {
            schema_version: CAPABILITY_REQUEST_SCHEMA_VERSION,
            input_schema: serde_json::json!({"type": "object"}),
            output_schema: serde_json::json!({"type": "object"}),
            permissions: RuntimePermissionRequest {
                network: self.security.runtime_network
                    || matches!(self.security.sandbox, SandboxProfile::Networked),
                filesystem_write,
                ..RuntimePermissionRequest::default()
            },
            artifact_contract: ArtifactContractRequest {
                kinds: Vec::new(),
                output_fields: Vec::new(),
            },
            evidence_contract: EvidenceContractRequest {
                required: false,
                selectors: Vec::new(),
            },
            config_entry_points: self
                .lifecycle
                .config_files
                .iter()
                .map(|reference| ConfigEntryPointRequest {
                    kind: ConfigEntryPointKind::File,
                    reference: reference.clone(),
                    required: false,
                })
                .collect(),
            capabilities: vec![CapabilityActionRequest {
                name: format!("{}.run", self.package.name),
                action: None,
                description: Some(
                    "Conservative capability request migrated from a schema v1 manifest"
                        .to_string(),
                ),
                effect: RequestedEffect::External,
                execution_mode: RequestedExecutionMode::SyncShort,
                required: Vec::new(),
                optional: Vec::new(),
                current_request_evidence: Vec::new(),
                input_roles: BTreeMap::new(),
                timeout_seconds: Some(self.run.timeout_seconds),
            }],
        }
    }
}

pub(crate) fn parse_minimum_runtime_version(
    requirement: &str,
    field: &str,
) -> SkillSdkResult<[u64; 3]> {
    let Some(version) = requirement.trim().strip_prefix(">=") else {
        return Err(SkillSdkError::new(
            "manifest_adapter_option_invalid",
            format!("field={field} requirement={requirement:?}"),
        ));
    };
    let components = version.split('.').collect::<Vec<_>>();
    if !(2..=3).contains(&components.len())
        || components.iter().any(|component| {
            component.is_empty() || !component.bytes().all(|byte| byte.is_ascii_digit())
        })
    {
        return Err(SkillSdkError::new(
            "manifest_adapter_option_invalid",
            format!("field={field} requirement={requirement:?}"),
        ));
    }
    let mut parsed = [0_u64; 3];
    for (index, component) in components.into_iter().enumerate() {
        parsed[index] = component.parse::<u64>().map_err(|_| {
            SkillSdkError::new(
                "manifest_adapter_option_invalid",
                format!("field={field} requirement={requirement:?}"),
            )
        })?;
    }
    Ok(parsed)
}

fn required_adapter_field<'a>(
    value: &'a Option<String>,
    adapter: BuildAdapter,
    field: &str,
) -> SkillSdkResult<&'a str> {
    value
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            SkillSdkError::new(
                "manifest_adapter_field_missing",
                format!("adapter={} field={field}", adapter.as_token()),
            )
        })
}

pub fn validate_safe_name(value: &str, field: &str) -> SkillSdkResult<()> {
    let valid = !value.is_empty()
        && value.len() <= 128
        && value.chars().all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || matches!(character, '_' | '-')
        });
    if !valid {
        return Err(SkillSdkError::new(
            "manifest_name_invalid",
            format!("field={field} value={value:?}"),
        ));
    }
    Ok(())
}

pub fn validate_relative_path(value: &str, field: &str, allow_dot: bool) -> SkillSdkResult<()> {
    let path = Path::new(value);
    let invalid = value.is_empty()
        || value.contains('\0')
        || path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
        || (!allow_dot && path == Path::new("."));
    if invalid {
        return Err(SkillSdkError::new(
            "manifest_path_unsafe",
            format!("field={field} value={value:?}"),
        ));
    }
    Ok(())
}

pub fn validate_sha256(value: &str, field: &str) -> SkillSdkResult<()> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(SkillSdkError::new(
            "manifest_digest_invalid",
            format!("field={field}"),
        ));
    }
    Ok(())
}

fn validate_platform_tokens(
    values: &[String],
    normalize: fn(&str) -> Option<&'static str>,
    field: &str,
) -> SkillSdkResult<()> {
    if values.is_empty()
        || values
            .iter()
            .any(|value| value != "any" && normalize(value).is_none())
    {
        return Err(SkillSdkError::new(
            "manifest_platform_invalid",
            format!("field={field} values={values:?}"),
        ));
    }
    Ok(())
}

fn valid_environment_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.chars().enumerate().all(|(index, character)| {
            (index > 0 && character.is_ascii_digit())
                || character.is_ascii_uppercase()
                || character == '_'
        })
}
