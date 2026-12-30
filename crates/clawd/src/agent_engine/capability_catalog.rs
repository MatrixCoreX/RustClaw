use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

use crate::{AppState, ClaimedTask};

const CAPABILITY_REF_PREFIX: &str = "capability:";

#[derive(Debug, Clone, Serialize)]
pub(super) struct CapabilityCatalogEntry {
    pub(super) capability_ref: String,
    pub(super) skill_id: String,
    pub(super) capability_id: String,
    pub(super) contract_sha256: String,
    pub(super) purpose: String,
    pub(super) semantic_tags: Vec<String>,
    pub(super) action: Option<String>,
    pub(super) contract: Value,
    pub(super) playbook_artifact: Option<Value>,
}

// Each view resolves task permissions afresh. Only expanded contracts need
// the playbook snapshot, and only search needs field names after hashing.
#[derive(Clone, Copy)]
enum CatalogView<'a> {
    Navigation,
    Search,
    Full,
    Expand(&'a BTreeSet<String>),
}

pub(super) fn navigation_entries(
    state: &AppState,
    task: &ClaimedTask,
) -> Vec<CapabilityCatalogEntry> {
    collect_catalog(state, task, None, CatalogView::Navigation)
}

#[cfg(test)]
pub(super) fn catalog_entries_for_task(
    state: &AppState,
    task: &ClaimedTask,
) -> Vec<CapabilityCatalogEntry> {
    catalog_for_selection(state, task, None)
}

pub(super) fn catalog_for_selection(
    state: &AppState,
    task: &ClaimedTask,
    selection: Option<&str>,
) -> Vec<CapabilityCatalogEntry> {
    collect_catalog(state, task, selection, CatalogView::Full)
}

fn collect_catalog(
    state: &AppState,
    task: &ClaimedTask,
    selection: Option<&str>,
    view: CatalogView<'_>,
) -> Vec<CapabilityCatalogEntry> {
    let access = crate::skills::TaskToolAccess::resolve(state, Some(task));
    let mut entries = Vec::new();
    let allowed = crate::capability_map::child_allowed_capabilities(state, task);
    let mut skills = state.planner_available_skills_for_task(task);
    if let Some(only) = selection {
        skills.retain(|skill| skill == only);
    }
    skills.sort();
    for skill in skills {
        let Some(manifest) = state.skill_manifest(&skill) else {
            continue;
        };
        let mut artifact = None;
        for capability in &manifest.planner_capabilities {
            let capability_id = capability.name.trim();
            if capability_id.is_empty()
                || !access.allows(&skill, Some(capability_id))
                || allowed
                    .as_ref()
                    .is_some_and(|names| !names.contains(capability_id))
            {
                continue;
            }
            let capability_ref = capability_ref(&skill, capability_id);
            if let CatalogView::Expand(refs) = view {
                if !refs.contains(&capability_ref) {
                    continue;
                }
            }
            let argument_schema = claw_core::skill_registry::planner_capability_argument_schema(
                manifest.input_schema.as_ref(),
                capability,
            )
            .unwrap_or_else(|error| json!({"schema_error": error}));
            let mut contract = json!({
                "schema_version": 1,
                "skill_id": skill,
                "capability_id": capability_id,
                "action": capability.action,
                "purpose": capability.description,
                "semantic_tags": capability.semantic_tags,
                "effect": capability.effect.map(|effect| effect.as_token()),
                "required": capability.required,
                "optional": capability.optional,
                "current_request_evidence": capability.current_request_evidence,
                "risk": capability.risk_level.or(manifest.risk_level).map(risk_token),
                "argument_schema": argument_schema,
                "output_schema": manifest.output_schema,
                "execution": {
                    "preferred": capability.preferred,
                    "once_per_task": capability.once_per_task,
                    "idempotent": capability.idempotent,
                    "execution_mode": capability.execution_mode.map(|mode| mode.as_token()),
                    "isolation_profile": capability.isolation_profile.map(|profile| profile.as_token()),
                    "network_access": capability.network_access,
                    "filesystem_write": capability.filesystem_write,
                    "external_publish": capability.external_publish,
                    "credential_access": capability.credential_access,
                    "credential_scope": capability.credential_scope.map(|scope| scope.as_token()),
                    "subprocess": capability.subprocess,
                    "package_install": capability.package_install,
                    "privilege_escalation": capability.privilege_escalation,
                    "reconciliation_capability": capability.reconciliation_capability,
                },
            });
            let contract_sha256 = sha256_hex(canonical_json(&contract).as_bytes());
            let playbook_artifact = match view {
                CatalogView::Navigation => {
                    contract = Value::Null;
                    None
                }
                CatalogView::Search => {
                    if let Some(fields) = contract.as_object_mut() {
                        fields.retain(|key, _| matches!(key.as_str(), "required" | "optional"));
                    }
                    None
                }
                CatalogView::Full | CatalogView::Expand(_) => artifact
                    .get_or_insert_with(|| playbook_artifact(state, &skill))
                    .clone(),
            };
            entries.push(CapabilityCatalogEntry {
                capability_ref,
                skill_id: skill.clone(),
                capability_id: capability_id.to_string(),
                contract_sha256,
                purpose: capability
                    .description
                    .as_deref()
                    .unwrap_or_default()
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
                semantic_tags: capability.semantic_tags.clone(),
                action: capability.action.clone(),
                contract,
                playbook_artifact,
            });
        }
    }
    entries.sort_by(|left, right| left.capability_ref.cmp(&right.capability_ref));
    entries
}

// The complete lookup and the ranked page must share one already-scoped
// snapshot. Absence and policy exclusion deliberately have the same result.
// A catalog match says nothing about a provider, a grant, or execution.
fn catalog_preflight(entries: &[CapabilityCatalogEntry], query: &str) -> Value {
    let selector = query.trim();
    let exact = entries.iter().any(|entry| {
        entry.capability_id == selector || entry.capability_ref == selector
    });
    let (status, reason) = if exact {
        ("listed", "exact_authorized_catalog_match")
    } else {
        ("unverified", "no_exact_authorized_catalog_match")
    };
    json!({
        "schema_version": 1,
        "scope": "task_authorized_catalog",
        "match_basis": "exact_capability_id_or_ref",
        "lookup_complete": true,
        "capability_status": status,
        "reason_code": reason,
        "provider_checked": false,
    })
}

#[cfg(test)]
pub(super) fn search_catalog(state: &AppState, task: &ClaimedTask, query: &str) -> Value {
    search_page(state, task, query, usize::MAX)
}

// Score only authorized entries. Materialize the expensive JSON descriptions
// and expansion hints only for the returned page. An exact selector wins over
// any fuzzy match, even if it shares many terms with other entries.
pub(super) fn search_page(
    state: &AppState,
    task: &ClaimedTask,
    query: &str,
    limit: usize,
) -> Value {
    let terms = query_terms(query);
    let entries = collect_catalog(state, task, None, CatalogView::Search);
    let preflight = catalog_preflight(&entries, query);
    let mut ranked = entries
        .iter()
        .filter_map(|entry| {
            let exact = entry.capability_id == query.trim() || entry.capability_ref == query.trim();
            let score = search_score(entry, &terms);
            (exact || score > 0).then_some((exact, score, entry))
        })
        .collect::<Vec<_>>();
    let count = ranked.len();
    let order = |a: &(bool, u64, &CapabilityCatalogEntry),
                 b: &(bool, u64, &CapabilityCatalogEntry)| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.capability_ref.cmp(&b.2.capability_ref))
    };
    let page = if count > limit {
        ranked.select_nth_unstable_by(limit, order).0
    } else {
        ranked.as_mut_slice()
    };
    page.sort_unstable_by(order);
    let matches = page
        .iter()
        .copied()
        .map(|(exact, score, entry)| {
            json!({
                "capability_ref": entry.capability_ref,
                "skill_id": entry.skill_id,
                "capability_id": entry.capability_id,
                "contract_sha256": entry.contract_sha256,
                "purpose": entry.purpose,
                "semantic_tags": entry.semantic_tags,
                "action": entry.action,
                "score": score,
                "auto_expand": exact || supports_expansion(entry, query, &terms),
                "expand_action": "expand",
            })
        })
        .collect::<Vec<_>>();
    let mut result = json!({
        "schema_version": 1,
        "catalog_kind": "authorized_capability_search",
        "catalog_preflight": preflight,
        "complete": count == matches.len(),
        "query": query,
        "returned_count": matches.len(),
        "matches": matches,
    });
    if count > limit {
        result["match_count"] = json!(count);
        result["truncated"] = json!(true);
    }
    result
}

pub(super) fn expand_catalog(
    state: &AppState,
    task: &ClaimedTask,
    references: &[String],
) -> Result<(Value, Vec<String>), String> {
    let requested = references.iter().cloned().collect::<BTreeSet<_>>();
    if requested.is_empty() {
        return Err("capability_catalog_expand_refs_missing".to_string());
    }
    let selected = collect_catalog(state, task, None, CatalogView::Expand(&requested));
    let found = selected
        .iter()
        .map(|entry| entry.capability_ref.clone())
        .collect::<BTreeSet<_>>();
    let unavailable = requested.difference(&found).cloned().collect::<Vec<_>>();
    if !unavailable.is_empty() {
        return Err(json!({
            "error_code": "capability_contract_not_authorized",
            "unavailable_refs": unavailable,
        })
        .to_string());
    }
    let groups = selected
        .iter()
        .map(|entry| entry.skill_id.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let mut contracts = Vec::with_capacity(selected.len());
    for entry in &selected {
        let mut value = serde_json::to_value(entry)
            .map_err(|_| "capability_contract_encode_failed".to_string())?;
        if let Some(artifact) = &entry.playbook_artifact {
            if let Some(path) = artifact.get("logical_path").and_then(Value::as_str) {
                let body = crate::load_prompt_template_for_state(state, path, "").0;
                if artifact.get("sha256").and_then(Value::as_str)
                    != Some(sha256_hex(body.as_bytes()).as_str())
                {
                    return Err("capability_documentation_generation_changed".to_string());
                }
                let actions = entry.action.iter().cloned().collect::<BTreeSet<_>>();
                let rendered = if entry.action.is_some() {
                    super::skill_action_docs::render(&body, &actions).unwrap_or(body)
                } else {
                    body
                };
                let rendered = crate::prompt_utils::project_prompt_template(&rendered);
                value["action_documentation"] = json!({"schema_version":1,
                    "source_artifact":artifact,"selected_action":entry.action,"text":rendered});
            }
        }
        contracts.push(value);
    }
    Ok((
        json!({
            "schema_version": 1,
            "catalog_kind": "authorized_capability_expansion",
            "complete": true,
            "returned_count": selected.len(),
            "contracts": contracts,
        }),
        groups,
    ))
}

#[cfg(test)]
pub(super) fn discovery_catalog_line(entry: &CapabilityCatalogEntry) -> String {
    catalog_line(entry, true, None)
}

pub(super) fn navigation_catalog_line(
    entry: &CapabilityCatalogEntry,
    native_description: Option<&str>,
) -> String {
    catalog_line(entry, false, native_description)
}

fn catalog_line(
    entry: &CapabilityCatalogEntry,
    include_contract: bool,
    native_description: Option<&str>,
) -> String {
    let mut attrs = Vec::new();
    if let Some(action) = &entry.action {
        attrs.push(format!("action={action}"));
    }
    // Omit purpose only when the exact complete text already exists in the
    // native tool supplied to this model request. All semantic tags remain in
    // navigation; truncated native descriptions never erase discovery evidence.
    if !native_description.is_some_and(|text| text.contains(entry.purpose.as_str())) {
        attrs.push(format!("purpose={}", entry.purpose));
    }
    if !entry.semantic_tags.is_empty() {
        attrs.push(format!("semantic_tags={}", entry.semantic_tags.join("|")));
    }
    if let Some(required) = entry
        .contract
        .get("required")
        .and_then(Value::as_array)
        .filter(|_| include_contract)
    {
        if !required.is_empty() {
            attrs.push(format!(
                "required={}",
                required
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("|")
            ));
        }
    }
    if include_contract {
        attrs.push(format!("contract_sha256={}", entry.contract_sha256));
    }
    attrs.push(format!("expand_ref={}", entry.capability_ref));
    format!("{}({})", entry.capability_id, attrs.join(","))
}

fn capability_ref(skill: &str, capability: &str) -> String {
    format!("{CAPABILITY_REF_PREFIX}{skill}/{capability}")
}

fn query_terms(query: &str) -> Vec<String> {
    query
        .split(|character: char| {
            !character.is_alphanumeric() && character != '_' && character != '-'
        })
        .map(str::trim)
        .filter(|term| !term.is_empty())
        .map(str::to_lowercase)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

// Match the model's catalog query against declared metadata only. Schema values,
// example payloads and the user's original turn never participate in ranking.
fn field_tokens(entry: &CapabilityCatalogEntry) -> BTreeSet<String> {
    let mut fields = BTreeSet::new();
    for key in ["required", "optional"] {
        for field in entry.contract[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            fields.extend(query_terms(field));
        }
    }
    // Output fields are often documented only in the short purpose. Limit
    // those matches to complete machine identifiers, never prose substrings.
    fields.extend(
        query_terms(&entry.purpose)
            .into_iter()
            .filter(|s| s.contains('_') && s.split('_').all(|word| !word.is_empty())),
    );
    fields
}

// Keep weak substring matches searchable without injecting an unrelated skill
// and its full schema into every subsequent planning round.
fn supports_expansion(entry: &CapabilityCatalogEntry, query: &str, terms: &[String]) -> bool {
    if terms.is_empty() {
        return false;
    }
    if entry.capability_id.eq_ignore_ascii_case(query) || entry.skill_id.eq_ignore_ascii_case(query)
    {
        return true;
    }
    let identifiers = format!(
        "{} {} {} {}",
        entry.capability_id,
        entry.skill_id,
        entry.action.as_deref().unwrap_or_default(),
        entry.semantic_tags.join(" ")
    )
    .to_lowercase();
    let mut tokens = query_terms(&identifiers)
        .into_iter()
        .collect::<BTreeSet<_>>();
    tokens.extend(
        identifiers
            .split(|c: char| !c.is_alphanumeric())
            .map(str::to_owned),
    );
    let hits = terms.iter().filter(|term| tokens.contains(*term)).count();
    if hits * 2 >= terms.len() {
        return true;
    }
    // A field such as "path" may occur on many tools. Fields can corroborate
    // an anchored match but cannot load a group on their own.
    if hits == 0 {
        return false;
    }
    let fields = field_tokens(entry);
    let corroborating = terms
        .iter()
        .filter(|term| !tokens.contains(*term) && fields.contains(*term))
        .count();
    (hits + corroborating) * 2 >= terms.len()
}

fn search_score(entry: &CapabilityCatalogEntry, terms: &[String]) -> u64 {
    if terms.is_empty() {
        return 1;
    }
    let capability = entry.capability_id.to_lowercase();
    let skill = entry.skill_id.to_lowercase();
    let action = entry.action.as_deref().unwrap_or_default().to_lowercase();
    let purpose = entry.purpose.to_lowercase();
    let tags = entry.semantic_tags.join(" ").to_lowercase();
    let fields = field_tokens(entry);
    terms
        .iter()
        .map(|term| {
            u64::from(capability == *term) * 16
                + u64::from(capability.contains(term)) * 8
                + u64::from(skill.contains(term)) * 4
                + u64::from(action.contains(term)) * 4
                + u64::from(tags.contains(term)) * 3
                + u64::from(fields.contains(term)) * 5
                + u64::from(purpose.contains(term)) * 2
        })
        .sum()
}

fn playbook_artifact(state: &AppState, skill: &str) -> Option<Value> {
    let logical_path = state.skill_registry_prompt_rel_path(skill)?;
    let body = crate::load_prompt_template_for_state(state, &logical_path, "").0;
    let digest = sha256_hex(body.as_bytes());
    Some(json!({
        "artifact_id": format!("prompt:{digest}"),
        "logical_path": logical_path,
        "sha256": digest,
        "size_bytes": body.len(),
        "load_action": "load_capability_groups",
    }))
}

fn risk_token(risk: claw_core::skill_registry::SkillRiskLevel) -> &'static str {
    match risk {
        claw_core::skill_registry::SkillRiskLevel::Unknown => "unknown",
        claw_core::skill_registry::SkillRiskLevel::Low => "low",
        claw_core::skill_registry::SkillRiskLevel::Medium => "medium",
        claw_core::skill_registry::SkillRiskLevel::High => "high",
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn canonical_json(value: &Value) -> String {
    // Value objects already use serde_json::Map at every depth. Copying
    // each key and subtree back into the same map type cannot change order.
    serde_json::to_string(value).unwrap_or_default()
}

#[cfg(test)]
#[path = "capability_catalog_tests.rs"]
mod tests;
