#[derive(Debug, Deserialize)]
struct SkillStoreMutationRequest {
    skill_name: String,
    #[serde(default)]
    allow_network: Option<bool>,
    #[serde(default)]
    preserve_config: Option<bool>,
    #[serde(default)]
    preserve_data: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
struct SkillStoreDependencyStatus {
    id: String,
    kind: &'static str,
    applicable: bool,
    installed: bool,
    status_code: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
}

fn inspect_declared_host_dependencies(
    dependency_ids: &[String],
    workspace_root: &Path,
) -> Vec<SkillStoreDependencyStatus> {
    let catalog = host_dependency_catalog();
    dependency_ids
        .iter()
        .map(|dependency_id| {
            let Some(definition) = catalog
                .iter()
                .find(|definition| definition.id == dependency_id)
            else {
                return SkillStoreDependencyStatus {
                    id: dependency_id.clone(),
                    kind: "host",
                    applicable: true,
                    installed: false,
                    status_code: "unknown",
                    version: None,
                };
            };
            let detected = detect_dependency(definition, workspace_root);
            SkillStoreDependencyStatus {
                id: dependency_id.clone(),
                kind: "host",
                applicable: true,
                installed: detected.is_some(),
                status_code: if detected.is_some() {
                    "installed"
                } else {
                    "missing"
                },
                version: detected.map(|(_, version)| version),
            }
        })
        .collect()
}

fn inspect_declared_runtime_assets(
    asset_ids: &[String],
    storage_directory: &Path,
) -> Vec<SkillStoreDependencyStatus> {
    inspect_declared_runtime_assets_for_target(
        asset_ids,
        storage_directory,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

fn inspect_declared_runtime_assets_for_target(
    asset_ids: &[String],
    storage_directory: &Path,
    os: &str,
    arch: &str,
) -> Vec<SkillStoreDependencyStatus> {
    let catalog = managed_runtime_asset_catalog();
    let marker_directory = storage_directory.join("runtime-assets");
    let cache_directory = storage_directory.join("modelscope");
    asset_ids
        .iter()
        .filter_map(|asset_id| {
            let Some(definition) = catalog
                .iter()
                .find(|definition| definition.id == asset_id)
            else {
                return Some(SkillStoreDependencyStatus {
                    id: asset_id.clone(),
                    kind: "runtime_asset",
                    applicable: true,
                    installed: false,
                    status_code: "unknown",
                    version: None,
                });
            };
            if !runtime_asset_supported_on_target(definition, os, arch) {
                return Some(SkillStoreDependencyStatus {
                    id: asset_id.clone(),
                    kind: "runtime_asset",
                    applicable: false,
                    installed: false,
                    status_code: "not_applicable",
                    version: None,
                });
            }
            let marker = marker_directory.join(format!("{}.json", definition.id));
            let installed =
                runtime_asset_marker_is_valid(&marker, definition, &cache_directory);
            Some(SkillStoreDependencyStatus {
                id: asset_id.clone(),
                kind: "runtime_asset",
                applicable: true,
                installed,
                status_code: if installed { "installed" } else { "missing" },
                version: None,
            })
        })
        .collect()
}

async fn get_skill_store_dependency_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(raw_skill_name): AxumPath<String>,
) -> (StatusCode, Json<ApiResponse<Value>>) {
    if let Err(response) = require_ui_identity(&state, &headers) {
        return response;
    }
    let skill_name = match validate_skill_store_mutation(&state, &raw_skill_name) {
        Ok(skill_name) => skill_name,
        Err(error) => return skill_store_error_response(error),
    };
    let install_spec = skill_store_install_spec(&state, &skill_name);
    let spec = match install_spec {
        Ok(spec) => spec,
        Err(error) => return skill_store_error_response(error),
    };
    let Some(spec) = spec else {
        return (
            StatusCode::OK,
            Json(ApiResponse {
                ok: true,
                data: Some(json!({
                    "schema_version": 1,
                    "skill_name": skill_name,
                    "checked_at_unix": now_unix_seconds(),
                    "all_installed": true,
                    "dependencies": [],
                })),
                error: None,
            }),
        );
    };
    let storage_directory = match state
        .core
        .skill_storage
        .resolved_directory_path(&skill_name)
    {
        Ok(path) => path,
        Err(error) => {
            return skill_store_error_response(SkillStoreOperationError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                SkillStoreErrorCode::DependencyStatusFailed,
                error,
            ));
        }
    };
    let workspace_root = state.skill_rt.workspace_root.clone();
    let checked_skill_name = skill_name.clone();
    let checked = tokio::task::spawn_blocking(move || {
        let mut dependencies =
            inspect_declared_host_dependencies(&spec.host_dependencies, &workspace_root);
        dependencies.extend(inspect_declared_runtime_assets(
            &spec.runtime_assets,
            &storage_directory,
        ));
        dependencies
    })
    .await;
    let dependencies = match checked {
        Ok(dependencies) => dependencies,
        Err(error) => {
            return skill_store_error_response(SkillStoreOperationError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                SkillStoreErrorCode::DependencyStatusFailed,
                format!("skill={checked_skill_name} join_error={error}"),
            ));
        }
    };
    let all_installed = dependencies
        .iter()
        .all(|dependency| !dependency.applicable || dependency.installed);
    (
        StatusCode::OK,
        Json(ApiResponse {
            ok: true,
            data: Some(json!({
                "schema_version": 1,
                "skill_name": skill_name,
                "checked_at_unix": now_unix_seconds(),
                "all_installed": all_installed,
                "dependencies": dependencies,
            })),
            error: None,
        }),
    )
}

fn catalog_uninstalled(
    state: &AppState,
    view: &crate::SkillViewsSnapshot,
) -> anyhow::Result<BTreeSet<String>> {
    use sha2::{Digest, Sha256};
    let raw = std::fs::read_to_string(active_runtime_config_path(state))?;
    let digest: [u8; 32] = Sha256::digest(raw.as_bytes()).into();
    let cache = &view.binding.catalog_uninstalled;
    if let Ok(guard) = cache.lock() {
        if let Some((previous, names)) = guard.as_ref() {
            if *previous == digest {
                return Ok(names.clone());
            }
        }
    }
    let config = toml::from_str::<toml::Value>(&raw)?;
    let names = uninstalled_in_view(&config, view);
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((digest, names.clone()));
    }
    Ok(names)
}

fn collect_uninstalled_skills(value: &toml::Value, state: &AppState) -> BTreeSet<String> {
    uninstalled_in_view(value, &state.get_skill_views_snapshot())
}

fn uninstalled_in_view(value: &toml::Value, view: &crate::SkillViewsSnapshot) -> BTreeSet<String> {
    let configured = value
        .get("skills")
        .and_then(|skills| skills.get("uninstalled_skills"))
        .and_then(toml::Value::as_array);
    if let Some(names) = configured {
        return names
            .iter()
            .filter_map(toml::Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(|name| view.registry.as_ref()
                .and_then(|registry| registry.resolve_canonical(name))
                .unwrap_or_else(|| crate::canonical_skill_name(name))
                .to_owned())
            .collect();
    }
    view.registry.as_ref()
        .map(|registry| registry.on_demand_names().into_iter().collect())
        .unwrap_or_default()
}

#[cfg(test)]
fn render_skill_name_array(names: &BTreeSet<String>) -> String {
    let values = names
        .iter()
        .map(|name| format!("{name:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("[{values}]")
}

#[cfg(test)]
fn render_skill_store_config(
    raw: &str,
    switches: &BTreeMap<String, bool>,
    uninstalled: &BTreeSet<String>,
) -> String {
    let rendered_switches = render_switches_inline_table(switches);
    let updated = upsert_skill_switches_line(raw, &rendered_switches);
    upsert_section_key_line(
        &updated,
        "skills",
        "uninstalled_skills",
        &render_skill_name_array(uninstalled),
    )
}

fn skill_store_item_is_locked(state: &AppState, skill_name: &str) -> bool {
    state.skill_is_fixed_on(skill_name)
        || state
            .get_skills_registry()
            .and_then(|registry| registry.planner_kind(skill_name))
            .is_some_and(|kind| kind == PlannerCapabilityKind::Tool)
}

fn skill_store_item_belongs_to_other_group(
    registry: &claw_core::skill_registry::SkillsRegistry,
    name: &str,
) -> bool {
    let Some(entry) = registry.get(name) else { return false };
    if entry.kind == SkillKind::External {
        return true;
    }
    if entry.fixed_on || registry.planner_kind(name) == Some(PlannerCapabilityKind::Tool) {
        return false;
    }
    entry.install_mode.as_deref() == Some("on_demand")
        || !matches!(entry.group.as_deref().map(str::trim), Some("image" | "audio" | "video" | "music"))
}

fn validate_skill_store_mutation(
    state: &AppState,
    raw_name: &str,
) -> SkillStoreOperationResult<String> {
    let skill_name = state.resolve_canonical_skill_name(raw_name.trim());
    if skill_name.is_empty() {
        return Err(SkillStoreOperationError::new(
            StatusCode::BAD_REQUEST,
            SkillStoreErrorCode::NameRequired,
            "skill_name=empty",
        ));
    }
    let exists = state
        .get_skills_registry()
        .as_ref()
        .is_some_and(|registry| registry.get(&skill_name).is_some());
    if !exists || hide_skill_in_ui(state, &skill_name) {
        return Err(SkillStoreOperationError::new(
            StatusCode::NOT_FOUND,
            SkillStoreErrorCode::UnknownSkill,
            format!("skill={skill_name}"),
        ));
    }
    if skill_store_item_is_locked(state, &skill_name) {
        return Err(SkillStoreOperationError::new(
            StatusCode::CONFLICT,
            SkillStoreErrorCode::LockedSkill,
            format!("skill={skill_name}"),
        ));
    }
    Ok(skill_name)
}

fn bundled_host_policy_grant(
    state: &AppState,
    skill_name: &str,
    manifest: &skill_sdk::PackageManifest,
) -> Result<skill_sdk::HostPolicyGrant, String> {
    let registry = state
        .get_skills_registry()
        .ok_or_else(|| "skills registry is unavailable".to_string())?;
    let entry = registry
        .get(skill_name)
        .ok_or_else(|| format!("registry entry is missing: {skill_name}"))?;
    bundled_host_policy_grant_for_entry(entry, skill_name, manifest)
}

fn bundled_host_policy_grant_for_entry(
    entry: &claw_core::skill_registry::SkillRegistryEntry,
    skill_name: &str,
    manifest: &skill_sdk::PackageManifest,
) -> Result<skill_sdk::HostPolicyGrant, String> {
    use claw_core::skill_registry::{Capability, SkillRiskLevel};
    use skill_sdk::{
        ApprovalSource, GrantedCapability, HostPolicyGrant, HostRiskLevel,
        HOST_POLICY_GRANT_SCHEMA_VERSION,
    };

    let request = manifest
        .effective_capability_request()
        .map_err(|error| error.to_string())?;
    let planner_grants = |selector: fn(&claw_core::skill_registry::PlannerCapabilityMapping) -> bool| {
        entry.planner_capabilities.iter().any(selector)
    };
    let permission_checks = [
        (
            request.permissions.llm_gateway,
            entry.resolved_capabilities.contains(&Capability::Llm),
            "llm_gateway",
        ),
        (
            request.permissions.network,
            entry.resolved_capabilities.contains(&Capability::Net)
                || planner_grants(|mapping| mapping.network_access == Some(true)),
            "network",
        ),
        (
            request.permissions.filesystem_read,
            entry.resolved_capabilities.contains(&Capability::FsRead),
            "filesystem_read",
        ),
        (
            request.permissions.filesystem_write,
            entry.resolved_capabilities.contains(&Capability::FsWrite)
                || planner_grants(|mapping| mapping.filesystem_write == Some(true)),
            "filesystem_write",
        ),
        (
            request.permissions.subprocess,
            entry.resolved_capabilities.contains(&Capability::Exec)
                || planner_grants(|mapping| mapping.subprocess == Some(true)),
            "subprocess",
        ),
        (
            request.permissions.package_install,
            entry.resolved_capabilities.contains(&Capability::Exec)
                || planner_grants(|mapping| mapping.package_install == Some(true)),
            "package_install",
        ),
        (
            request.permissions.privilege_escalation,
            entry.resolved_capabilities.contains(&Capability::ExecSudo)
                || planner_grants(|mapping| mapping.privilege_escalation == Some(true)),
            "privilege_escalation",
        ),
        (
            request.permissions.external_publish,
            planner_grants(|mapping| mapping.external_publish == Some(true)),
            "external_publish",
        ),
    ];
    for (requested, granted, permission) in permission_checks {
        if requested && !granted {
            return Err(format!(
                "manifest requests {permission} but bundled registry does not grant it"
            ));
        }
    }
    for credential in &request.permissions.credential_refs {
        if !entry
            .resolved_capabilities
            .iter()
            .any(|capability| {
                capability == &Capability::Secrets(credential.clone())
                    || capability == &Capability::OptionalSecrets(credential.clone())
            })
        {
            return Err(format!(
                "manifest requests ungranted credential reference: {credential}"
            ));
        }
    }
    let risk_level = match entry.risk_level.unwrap_or(SkillRiskLevel::High) {
        SkillRiskLevel::Low => HostRiskLevel::Low,
        SkillRiskLevel::Medium => HostRiskLevel::Medium,
        SkillRiskLevel::High | SkillRiskLevel::Unknown => HostRiskLevel::High,
    };
    let grant = HostPolicyGrant {
        schema_version: HOST_POLICY_GRANT_SCHEMA_VERSION,
        skill_name: skill_name.to_string(),
        version: manifest.package.version.clone(),
        semantic_contract_digest: manifest
            .capability_request_digest()
            .map_err(|error| error.to_string())?,
        capabilities: request
            .capabilities
            .iter()
            .map(|capability| GrantedCapability {
                name: capability.name.clone(),
                action: capability.action.clone(),
            })
            .collect(),
        permissions: request.permissions,
        risk_level,
        auto_invocable: entry.auto_invocable.unwrap_or(false),
        requires_confirmation: entry
            .requires_confirmation
            .unwrap_or(risk_level == HostRiskLevel::High),
        approval_source: ApprovalSource::ReleaseBaseline,
        approved_at_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            .max(1),
    };
    grant
        .validate_against(manifest)
        .map_err(|error| error.to_string())?;
    Ok(grant)
}

pub(crate) fn repair_bundled_skill_admission_offline(
    workspace_root: &Path,
    config: &claw_core::config::AppConfig,
    skill_name: &str,
) -> Result<crate::skill_admission::OverlaySnapshot, String> {
    let skill_name = skill_name.trim();
    if skill_name.is_empty() {
        return Err("skill name is required".to_string());
    }
    let registry_path = config
        .skills
        .registry_path
        .as_deref()
        .ok_or_else(|| "skills.registry_path is required".to_string())?;
    let registry_path = if Path::new(registry_path).is_absolute() {
        PathBuf::from(registry_path)
    } else {
        workspace_root.join(registry_path)
    };
    let registry = claw_core::skill_registry::SkillsRegistry::load_from_path(&registry_path)?;
    let entry = registry
        .get(skill_name)
        .ok_or_else(|| format!("bundled registry entry is missing: {skill_name}"))?;
    if !refresh_bundled_install_in_offline_repair(entry.install_mode.as_deref()) {
        return Err(format!(
            "offline admission repair requires an on-demand bundled skill: {skill_name}"
        ));
    }
    let service = crate::skill_admission::SkillAdmissionService::from_config(workspace_root, config)
        .map_err(|error| error.to_string())?;
    let mut mutations = service
        .current_repair_inputs()
        .map_err(|error| error.to_string())?;
    if !mutations.iter().any(|mutation| {
        mutation.metadata.name.as_str().eq(skill_name)
            && mutation.metadata.source
                == crate::skill_admission::SkillAdmissionSource::BundledBase
    }) {
        return Err(format!(
            "skill_admission_repair_target_missing: skill={skill_name}"
        ));
    }
    let package_store =
        skill_sdk::InstallReceiptStore::new(workspace_root.join("data/skill-packages"));
    for mutation in &mut mutations {
        if mutation.metadata.source
            != crate::skill_admission::SkillAdmissionSource::BundledBase
        {
            continue;
        }
        let name = mutation.metadata.name.as_str();
        let entry = registry
            .get(name)
            .ok_or_else(|| format!("skill_admission_base_entry_missing: skill={name}"))?;
        if !refresh_bundled_install_in_offline_repair(entry.install_mode.as_deref()) {
            // Release-owned skills are retired from the overlay by the startup
            // reconciliation pass. Keep this repair scoped to on-demand
            // packages if a concurrent release transition is still settling.
            continue;
        }
        let verified = package_store
            .verified_current_install(name)
            .map_err(|error| format!("current install is not verified: skill={name} {error}"))?;
        let grant = bundled_host_policy_grant_for_entry(entry, name, &verified.manifest)?;
        let prompt = bundled_prompt_for_offline_repair(workspace_root, &entry.prompt_file)?;
        let manifest_path = registry
            .package_manifest_path(name)
            .ok_or_else(|| format!("skill_admission_manifest_missing: skill={name}"))?;
        mutation.metadata = crate::skill_admission::ExternalSkillMetadata {
            name: name.to_string(),
            source: crate::skill_admission::SkillAdmissionSource::BundledBase,
            package_manifest_path: manifest_path.to_string(),
            description: entry.description.clone().unwrap_or_default(),
            aliases: entry.aliases.clone(),
            group: entry
                .group
                .clone()
                .unwrap_or_else(|| "extensions".to_string()),
        };
        mutation.prompt = prompt;
        mutation.grant = Some(grant);
    }
    service
        .repair_current_generation(mutations)
        .map_err(|error| error.to_string())
}

pub(crate) fn bootstrap_bundled_skill_admissions_offline(
    workspace_root: &Path,
    config: &claw_core::config::AppConfig,
    resource_skips: &BTreeSet<String>,
) -> Result<crate::skill_admission::OverlaySnapshot, String> {
    let registry_path = config
        .skills
        .registry_path
        .as_deref()
        .ok_or_else(|| "skills.registry_path is required".to_string())?;
    let registry_path = if Path::new(registry_path).is_absolute() {
        PathBuf::from(registry_path)
    } else {
        workspace_root.join(registry_path)
    };
    let registry = claw_core::skill_registry::SkillsRegistry::load_from_path(&registry_path)?;
    let package_store =
        skill_sdk::InstallReceiptStore::new(workspace_root.join("data/skill-packages"));
    let service = crate::skill_admission::SkillAdmissionService::from_config(workspace_root, config)
        .map_err(|error| error.to_string())?;
    let mut skill_names = registry.on_demand_names();
    skill_names.sort_unstable();
    if let Some(skill_name) = resource_skips
        .iter()
        .find(|skill_name| !skill_names.contains(skill_name))
    {
        return Err(format!(
            "bundled resource skip is not an on-demand skill: skill={skill_name}"
        ));
    }
    let mut mutations = Vec::with_capacity(skill_names.len());
    for skill_name in skill_names {
        if resource_skips.contains(&skill_name) {
            continue;
        }
        let entry = registry
            .get(&skill_name)
            .ok_or_else(|| format!("bundled registry entry is missing: {skill_name}"))?;
        let verified = package_store
            .verified_current_install(&skill_name)
            .map_err(|error| format!("bundled package is not verified: skill={skill_name} {error}"))?;
        let grant = bundled_host_policy_grant_for_entry(entry, &skill_name, &verified.manifest)?;
        let prompt = bundled_prompt_for_offline_repair(workspace_root, &entry.prompt_file)?;
        let manifest_path = registry
            .package_manifest_path(&skill_name)
            .ok_or_else(|| format!("skill_admission_manifest_missing: skill={skill_name}"))?;
        mutations.push(crate::skill_admission::AdmissionMutation {
            metadata: crate::skill_admission::ExternalSkillMetadata {
                name: skill_name,
                source: crate::skill_admission::SkillAdmissionSource::BundledBase,
                package_manifest_path: manifest_path.to_string(),
                description: entry.description.clone().unwrap_or_default(),
                aliases: entry.aliases.clone(),
                group: entry
                    .group
                    .clone()
                    .unwrap_or_else(|| "extensions".to_string()),
            },
            prompt,
            state: skill_sdk::AdmissionState::Enabled,
            grant: Some(grant),
        });
    }
    service
        .admit_bundled_batch_with_resource_skips(mutations, resource_skips)
        .map_err(|error| error.to_string())
}

pub(crate) async fn prepare_bundled_runtime_assets_offline(
    workspace_root: &Path,
    config: &claw_core::config::AppConfig,
    package_root: &Path,
    storage_root: &Path,
) -> Result<BTreeMap<String, Vec<String>>, String> {
    let registry_path = config
        .skills
        .registry_path
        .as_deref()
        .ok_or_else(|| "skills.registry_path is required".to_string())?;
    let registry_path = if Path::new(registry_path).is_absolute() {
        PathBuf::from(registry_path)
    } else {
        workspace_root.join(registry_path)
    };
    let registry = claw_core::skill_registry::SkillsRegistry::load_from_path(&registry_path)?;
    let package_store = skill_sdk::InstallReceiptStore::new(package_root);
    fs::create_dir_all(storage_root).map_err(|error| error.to_string())?;
    let control = skill_sdk::InstallControl::new(Arc::new(AtomicBool::new(false)))
        .without_source_build();
    let mut installed = BTreeMap::new();
    for skill_name in registry.on_demand_names() {
        let verified = package_store
            .verified_current_install(&skill_name)
            .map_err(|error| format!("bundled package is not verified: skill={skill_name} {error}"))?;
        if verified.manifest.install.runtime_assets.is_empty() {
            continue;
        }
        let skill_storage = storage_root.join(&skill_name);
        let asset_ids = install_declared_runtime_assets_from_root(
            &verified.manifest.install.runtime_assets,
            &verified.install_dir,
            &skill_storage,
            &control,
        )
        .await
        .map_err(|error| {
            format!(
                "bundled runtime asset preparation failed: skill={skill_name} asset={} code={} detail={}",
                error.asset_id, error.code, error.detail
            )
        })?;
        installed.insert(skill_name, asset_ids);
    }
    Ok(installed)
}

pub(crate) fn refresh_stale_bundled_skill_admissions_offline(
    workspace_root: &Path,
    config: &claw_core::config::AppConfig,
) -> Result<Option<crate::skill_admission::OverlaySnapshot>, String> {
    let Some(registry_path) = config.skills.registry_path.as_deref() else {
        return Ok(None);
    };
    let registry_path = if Path::new(registry_path).is_absolute() {
        PathBuf::from(registry_path)
    } else {
        workspace_root.join(registry_path)
    };
    let registry = claw_core::skill_registry::SkillsRegistry::load_from_path(&registry_path)?;
    let service = crate::skill_admission::SkillAdmissionService::from_config(workspace_root, config)
        .map_err(|error| error.to_string())?;
    let snapshot = service
        .catalog_snapshot()
        .map_err(|error| error.to_string())?;
    let release_owned_bundled = snapshot
        .sources
        .iter()
        .filter_map(|(skill_name, source)| {
            if *source != crate::skill_admission::SkillAdmissionSource::BundledBase {
                return None;
            }
            registry
                .get(skill_name)
                .is_some_and(|entry| {
                    entry.install_mode.as_deref() != Some("on_demand")
                })
                .then(|| skill_name.clone())
        })
        .collect::<BTreeSet<_>>();
    if !release_owned_bundled.is_empty() {
        let retired = service
            .retire_release_owned_bundled(&release_owned_bundled)
            .map_err(|error| error.to_string())?;
        return match refresh_stale_bundled_skill_admissions_offline(workspace_root, config)? {
            Some(refreshed) => Ok(Some(refreshed)),
            None => Ok(Some(retired)),
        };
    }
    let package_root = workspace_root.join("data/skill-packages");
    let package_store = skill_sdk::InstallReceiptStore::new(&package_root);
    let resolver = skill_sdk::SkillRuntimeResolver::new(&package_root);

    for (skill_name, binding) in &snapshot.execution_bindings {
        if snapshot.source(skill_name)
            != Some(crate::skill_admission::SkillAdmissionSource::BundledBase)
        {
            continue;
        }
        let Some(entry) = registry.get(skill_name) else {
            continue;
        };
        if !refresh_bundled_install_in_offline_repair(entry.install_mode.as_deref()) {
            continue;
        }
        let Ok(current) = package_store.verified_current_install(skill_name) else {
            continue;
        };
        let current_receipt_digest = current.receipt.digest().map_err(|error| error.to_string())?;
        let pinned_available = resolver
            .pin_exact(
                skill_name,
                &binding.version,
                &binding.manifest_digest,
                &binding.install_receipt_digest,
            )
            .is_ok();
        if bundled_admission_binding_needs_refresh(
            binding,
            &current.receipt.version,
            &current.receipt.manifest_digest,
            &current_receipt_digest,
            pinned_available,
        ) {
            return repair_bundled_skill_admission_offline(workspace_root, config, skill_name)
                .map(Some);
        }
    }
    Ok(None)
}

fn bundled_admission_binding_needs_refresh(
    binding: &crate::skill_admission::AdmissionExecutionBinding,
    current_version: &str,
    current_manifest_digest: &str,
    current_receipt_digest: &str,
    pinned_available: bool,
) -> bool {
    !pinned_available
        || binding.version != current_version
        || binding.manifest_digest != current_manifest_digest
        || binding.install_receipt_digest != current_receipt_digest
}

fn refresh_bundled_install_in_offline_repair(install_mode: Option<&str>) -> bool {
    install_mode == Some("on_demand")
}

fn bundled_prompt_for_offline_repair(
    workspace_root: &Path,
    logical_path: &str,
) -> Result<String, String> {
    let (prompt, resolved_source) = claw_core::prompt_layers::load_prompt_template_for_vendor(
        workspace_root,
        "default",
        logical_path,
        "",
    );
    if prompt.trim().is_empty() {
        return Err(format!(
            "prompt resolution failed: logical_path={logical_path} resolved_source={resolved_source}"
        ));
    }
    Ok(prompt)
}

fn update_skill_store_installation(
    state: &AppState,
    skill_name: &str,
    installed: bool,
) -> SkillStoreOperationResult<Value> {
    let service = admission_service(state).map_err(|error| {
        SkillStoreOperationError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            SkillStoreErrorCode::ConfigWriteFailed,
            error,
        )
    })?;
    let before = match service.snapshot() {
        Ok(snapshot) => Some(snapshot),
        Err(_snapshot_error)
            if installed
                && service.is_bundled_skill(skill_name).map_err(|error| {
                    SkillStoreOperationError::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        SkillStoreErrorCode::ConfigWriteFailed,
                        error,
                    )
                })? =>
        {
            // A repair may be the only way to replace a bundled skill whose
            // previously pinned package was lost. commit_mutation still
            // validates the complete replacement generation before activation.
            None
        }
        Err(error) => {
            return Err(SkillStoreOperationError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                SkillStoreErrorCode::ConfigWriteFailed,
                error,
            ));
        }
    };
    if !installed
        && before
            .as_ref()
            .and_then(|snapshot| snapshot.state(skill_name))
            == Some(skill_sdk::AdmissionState::Tombstoned)
    {
        let reload = reload_skill_views(state).map_err(|error| {
            SkillStoreOperationError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                SkillStoreErrorCode::RuntimeReloadFailed,
                error,
            )
        })?;
        return Ok(json!({
            "skill_name": skill_name,
            "installed": false,
            "enabled": false,
            "already_tombstoned": true,
            "reload": reload,
        }));
    }
    let verified = skill_sdk::InstallReceiptStore::new(skill_package_root(state))
        .verified_current_install(skill_name)
        .map_err(|error| {
            SkillStoreOperationError::new(
                StatusCode::CONFLICT,
                SkillStoreErrorCode::InstallFailed,
                error,
            )
        })?;
    let grant = bundled_host_policy_grant(state, skill_name, &verified.manifest).map_err(|error| {
        SkillStoreOperationError::new(
            StatusCode::CONFLICT,
            SkillStoreErrorCode::ConfigWriteFailed,
            error,
        )
    })?;
    let registry = state.get_skills_registry().ok_or_else(|| {
        SkillStoreOperationError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            SkillStoreErrorCode::RegistryUnavailable,
            "registry=unavailable",
        )
    })?;
    let entry = registry.get(skill_name).ok_or_else(|| {
        SkillStoreOperationError::new(
            StatusCode::NOT_FOUND,
            SkillStoreErrorCode::UnknownSkill,
            format!("skill={skill_name}"),
        )
    })?;
    let prompt = crate::load_prompt_template_for_state(state, &entry.prompt_file, "").0;
    let target_state = if installed {
        skill_sdk::AdmissionState::Enabled
    } else {
        skill_sdk::AdmissionState::Tombstoned
    };
    let snapshot_result = if before
        .as_ref()
        .and_then(|snapshot| snapshot.source(skill_name))
        == Some(crate::skill_admission::SkillAdmissionSource::ExternalOverlay)
    {
        service.set_state(skill_name, target_state, None)
    } else {
        service.admit_bundled(crate::skill_admission::AdmissionMutation {
            metadata: crate::skill_admission::ExternalSkillMetadata {
                name: skill_name.to_string(),
                source: crate::skill_admission::SkillAdmissionSource::BundledBase,
                package_manifest_path: registry
                    .package_manifest_path(skill_name)
                    .unwrap_or_default()
                    .to_string(),
                description: entry.description.clone().unwrap_or_default(),
                aliases: entry.aliases.clone(),
                group: entry
                    .group
                    .clone()
                    .unwrap_or_else(|| "extensions".to_string()),
            },
            prompt,
            state: target_state,
            grant: Some(grant),
        })
    };
    let snapshot = snapshot_result.map_err(|error| {
            SkillStoreOperationError::new(
                StatusCode::CONFLICT,
                SkillStoreErrorCode::ConfigWriteFailed,
                error,
            )
        })?;
    let reload = reload_skill_views(state).map_err(|error| {
        SkillStoreOperationError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            SkillStoreErrorCode::RuntimeReloadFailed,
            error,
        )
    })?;
    Ok(json!({
        "skill_name": skill_name,
        "installed": installed,
        "enabled": installed,
        "registry_generation": snapshot.generation,
        "registry_generation_digest": snapshot.generation_digest,
        "reload": reload,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct SkillStoreCatalogQuery {
    page: Option<usize>,
    page_size: Option<usize>,
    q: Option<String>,
}

async fn get_skill_store_catalog(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<SkillStoreCatalogQuery>,
) -> (StatusCode, Json<ApiResponse<Value>>) {
    // Auth can wait on SQLite. Manifest and receipt checks are synchronous too.
    tokio::task::spawn_blocking(move || read_skill_store_catalog(state, headers, query))
        .await
        .unwrap_or_else(|error| {
            skill_store_error_response(SkillStoreOperationError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                SkillStoreErrorCode::OperationStateFailed,
                error.to_string(),
            ))
        })
}

fn read_skill_store_catalog(
    state: AppState,
    headers: HeaderMap,
    query: SkillStoreCatalogQuery,
) -> (StatusCode, Json<ApiResponse<Value>>) {
    if let Err(response) = require_ui_identity(&state, &headers) {
        return response;
    }
    if let Err(error) = initialize_skill_store_operations(&state) {
        return skill_store_error_response(error);
    }
    let view = state.get_skill_views_snapshot();
    let mut uninstalled = match catalog_uninstalled(&state, &view) {
        Ok(names) => names,
        Err(error) => {
            return skill_store_error_response(SkillStoreOperationError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                SkillStoreErrorCode::ConfigReadFailed,
                error,
            ));
        }
    };
    let admission_snapshot = match &view.binding.catalog_reader {
        Some(reader) => reader.snapshot().ok(),
        None => admission_service(&state).ok().and_then(|service| service.catalog_snapshot().ok()),
    };
    if let Some(snapshot) = &admission_snapshot {
        for name in snapshot
            .enabled
            .iter()
            .chain(snapshot.disabled.iter())
            .chain(snapshot.awaiting_policy.iter())
        {
            uninstalled.remove(name);
        }
        uninstalled.extend(snapshot.tombstoned.iter().cloned());
    }
    let Some(registry) = view.registry.as_ref() else {
        return skill_store_error_response(SkillStoreOperationError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            SkillStoreErrorCode::RegistryUnavailable,
            "registry=unavailable",
        ));
    };
    let runtime_enabled = &view.skills_list;
    let operations = skill_store_operation_store(&state).list().unwrap_or_default();
    let active_operation = operations.iter().rev()
        .find(|op| !op.status.is_terminal()).cloned();
    let recent_operations = operations.into_iter()
        .rev()
        .take(20)
        .collect::<Vec<_>>();
    let mut names = registry.all_names();
    names.sort_unstable();
    let normalized_query = query.q.unwrap_or_default().trim().to_lowercase();
    names.retain(|name| {
        if hide_skill_in_ui(&state, name)
            || !skill_store_item_belongs_to_other_group(registry, name)
        {
            return false;
        }
        if normalized_query.is_empty() {
            return true;
        }
        registry.get(name).is_some_and(|entry| {
            name.to_lowercase().contains(&normalized_query)
                || entry
                    .description
                    .as_deref()
                    .is_some_and(|value| value.to_lowercase().contains(&normalized_query))
                || entry
                    .description_zh
                    .as_deref()
                    .is_some_and(|value| value.to_lowercase().contains(&normalized_query))
                || entry
                    .group
                    .as_deref()
                    .is_some_and(|value| value.to_lowercase().contains(&normalized_query))
        })
    });
    let total = names.len();
    let page_size = query.page_size.unwrap_or(48).clamp(1, 100);
    let total_pages = total.div_ceil(page_size).max(1);
    let page = query.page.unwrap_or(1).max(1).min(total_pages);
    let start = page.saturating_sub(1).saturating_mul(page_size);
    let page_names = names
        .into_iter()
        .skip(start)
        .take(page_size)
        .collect::<Vec<_>>();
    let page_uninstalled = page_names
        .iter()
        .filter(|name| uninstalled.contains(*name))
        .cloned()
        .collect::<Vec<_>>();
    let package_resolver = skill_sdk::SkillRuntimeResolver::new(skill_package_root(&state));
    let items = page_names
        .into_iter()
        .filter_map(|name| {
            let entry = registry.get(&name)?;
            let configured_installed = admission_snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.state(&name))
                .map(|admission_state| {
                    admission_state != skill_sdk::AdmissionState::Tombstoned
                })
                .unwrap_or_else(|| !uninstalled.contains(&name));
            let installed_launch = if matches!(entry.kind, SkillKind::Runner | SkillKind::External)
            {
                package_resolver.inspect_current(&name).ok()
            } else {
                None
            };
            let package_available = !matches!(entry.kind, SkillKind::Runner | SkillKind::External)
                || installed_launch.is_some();
            let installed = configured_installed && package_available;
            let installation_issue = if configured_installed && !package_available {
                Some("package_missing")
            } else {
                None
            };
            let (config_files, existing_config_files) = skill_config_state_in_registry(&state, &name, registry);
            let storage = registry.storage(&name);
            let private_data_state = storage
                .map(|declaration| {
                    state
                        .core
                        .skill_storage
                        .data_state(&name, &declaration.kind)
                })
                .transpose()
                .ok()
                .flatten();
            let manifest = registry.package_manifest_path(&name).and_then(|path| {
                view.binding.source_catalog.metadata(&state.skill_rt.workspace_root.join(path)).ok()
            });
            Some(json!({
                "name": name,
                "description": entry.description,
                "description_zh": entry.description_zh,
                "group": entry.group,
                "catalog_section": "other",
                "kind": skill_kind_token(entry.kind),
                "source_kind": if entry.kind == SkillKind::External {
                    "third_party"
                } else if entry.install_mode.as_deref() == Some("on_demand") {
                    "bundled_optional"
                } else {
                    "bundled_core"
                },
                "source": manifest.as_ref().and_then(|value| value.package.source.as_deref()),
                "installed": installed,
                "configured_installed": configured_installed,
                "package_available": package_available,
                "installation_issue": installation_issue,
                "enabled": installed && runtime_enabled.contains(&entry.name),
                "admission_state": admission_snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.state(&name))
                    .and_then(|state| serde_json::to_value(state).ok()),
                "install_mode": entry.install_mode,
                "build_adapter": manifest.as_ref().map(|value| value.adapter.as_token()),
                "build_network_policy": manifest.as_ref().map(|value| match value.network {
                    skill_sdk::BuildNetworkPolicy::Deny => "deny",
                    skill_sdk::BuildNetworkPolicy::ApprovalRequired => "approval_required",
                }),
                "host_dependencies": manifest
                    .as_ref()
                    .map(|value| &value.install.host_dependencies),
                "runtime_assets": manifest
                    .as_ref()
                    .map(|value| &value.install.runtime_assets),
                "min_memory_mb": manifest
                    .as_ref()
                    .map(|value| value.install.resources.min_memory_mb),
                "min_free_disk_mb": manifest
                    .as_ref()
                    .map(|value| value.install.resources.min_free_disk_mb),
                "supported_os": manifest.as_ref().map(|value| &value.package.supported_os),
                "supported_arch": manifest.as_ref().map(|value| &value.package.supported_arch),
                "package_version": manifest.as_ref().map(|value| value.package.version.as_str()),
                "installed_version": installed_launch.as_ref().map(|value| value.version.as_str()),
                "protocol": manifest.as_ref().map(|value| value.package.protocol.as_str()),
                "config_files": config_files,
                "existing_config_files": existing_config_files,
                "storage_kind": storage.map(|value| value.kind.as_str()),
                "private_data_state": private_data_state,
                "skill": build_skill_list_item_in_view(&state, &view, &entry.name),
            }))
        })
        .collect::<Vec<_>>();
    (
        StatusCode::OK,
        Json(ApiResponse {
            ok: true,
            data: Some(json!({
                "items": items,
                "uninstalled_skill_names": page_uninstalled,
                "page": page,
                "page_size": page_size,
                "total": total,
                "has_more": start.saturating_add(page_size) < total,
                "query": normalized_query,
                "active_operation": active_operation,
                "recent_operations": recent_operations,
            })),
            error: None,
        }),
    )
}
