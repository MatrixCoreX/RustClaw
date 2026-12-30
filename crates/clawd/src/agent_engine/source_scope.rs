//! Task-local restrictions only narrow the set authorized by the host.
use super::capability_discovery::RUNTIME_CAPABILITY_LOADER_TOOL;
use crate::{capability_map::PlannerNativeCapabilityGroup, AgentAction, AppState, ClaimedTask};
use serde_json::{json, Value};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct SourceScope {
    pub(super) skill: String,
    namespace: String,
}

pub(super) fn valid_namespace(n: &Value) -> bool {
    n.as_str().is_some_and(|s| {
        !s.trim().is_empty()
            && s.trim() == s
            && s.chars().count() <= 256
            && !s.chars().any(char::is_control)
            && !s.contains("{{")
    })
}

impl SourceScope {
    pub(super) fn new(
        state: &AppState,
        task: &ClaimedTask,
        skills: &[String],
        namespace: &Value,
    ) -> Result<Self, String> {
        let [skill] = skills else {
            return Err("source_scope_requires_single_skill".into());
        };
        if !valid_namespace(namespace) {
            return Err("source_scope_invalid".into());
        }
        let scope = Self {
            skill: skill.clone(),
            namespace: namespace.as_str().unwrap_or_default().to_owned(),
        };
        if scope.allowed(state, task).is_empty() {
            return Err("source_scope_unavailable".into());
        }
        Ok(scope)
    }
    // Re-evaluate visibility and effects after grant changes and on checkpoint replay.
    fn allowed(&self, state: &AppState, task: &ClaimedTask) -> BTreeSet<String> {
        if self.skill.is_empty() || !valid_namespace(&json!(self.namespace)) {
            return BTreeSet::new();
        }
        super::capability_catalog::catalog_for_selection(state, task, Some(&self.skill))
            .into_iter()
            .filter(|e| {
                e.skill_id == self.skill
                    && e.contract["effect"] == "observe"
                    && e.contract["required"]
                        .as_array()
                        .is_some_and(|v| v.iter().any(|k| k == "namespace"))
            })
            .map(|e| e.capability_id)
            .collect()
    }
    pub(super) fn filter_groups(
        &self,
        state: &AppState,
        task: &ClaimedTask,
        groups: &mut Vec<PlannerNativeCapabilityGroup>,
    ) {
        let allowed = self.allowed(state, task);
        groups.retain_mut(|g| {
            if g.skill_name != self.skill {
                return false;
            }
            g.capability_names.retain(|n| allowed.contains(n));
            g.capability_descriptions.retain(|n, _| allowed.contains(n));
            g.capability_argument_schemas
                .retain(|n, _| allowed.contains(n));
            for schema in g.capability_argument_schemas.values_mut() {
                if let Some(v) = schema.pointer_mut("/properties/namespace") {
                    *v = json!({"type":"string","enum":[self.namespace]});
                }
            }
            !g.capability_names.is_empty()
        });
    }
    fn permits(&self, allowed: &BTreeSet<String>, action: &AgentAction) -> bool {
        match action {
            AgentAction::Respond { .. }
            | AgentAction::Think { .. }
            | AgentAction::SynthesizeAnswer { .. } => true,
            AgentAction::CallCapability { capability, args } => {
                allowed.contains(capability)
                    && args.get("namespace").and_then(Value::as_str)
                        == Some(self.namespace.as_str())
                    && args.get("action").is_none()
            }
            AgentAction::CallTool { tool, .. } => {
                tool == super::planning::NATIVE_CONTROL_ACTIVE_TURN_TOOL
            }
            AgentAction::CallSkill { .. } => false,
        }
    }
    pub(super) fn check_actions(
        &self,
        state: &AppState,
        task: &ClaimedTask,
        actions: &[AgentAction],
    ) -> Result<(), String> {
        let names = self.allowed(state, task);
        if !actions.iter().all(|a| self.permits(&names, a)) {
            return Err("source_scope_violation".into());
        }
        Ok(())
    }
}

fn search_args(action: &AgentAction) -> Option<(&str, &Value)> {
    match action {
        AgentAction::CallTool { tool, args }
            if tool == RUNTIME_CAPABILITY_LOADER_TOOL && args["op"] == "search" =>
        {
            Some((tool, args))
        }
        AgentAction::CallCapability { capability, args }
            if capability == crate::mcp_runtime::MCP_CATALOG_SEARCH_CAPABILITY =>
        {
            Some((capability, args))
        }
        _ => None,
    }
}
pub(super) fn can_continue_search(current: &AgentAction, next: Option<&AgentAction>) -> bool {
    search_args(current).is_some()
        && next.and_then(search_args).is_some_and(|(_, args)| {
            !super::action_batch_contract::value_contains_runtime_reference(args)
        })
}
pub(super) fn coalesce_searches(actions: Vec<AgentAction>) -> Vec<AgentAction> {
    // Step references and synthesis depend on positions. Do not renumber
    // them when compacting an otherwise independent metadata batch.
    if actions.len() < 2
        || !actions
            .windows(2)
            .any(|pair| search_args(&pair[0]).is_some() && search_args(&pair[1]).is_some())
        || actions.iter().any(|a| match a {
            AgentAction::CallTool { args, .. }
            | AgentAction::CallSkill { args, .. }
            | AgentAction::CallCapability { args, .. } => {
                super::action_batch_contract::value_contains_runtime_reference(args)
            }
            _ => true,
        })
    {
        return actions;
    }
    let mut seen = BTreeSet::new();
    actions
        .into_iter()
        .filter(|a| {
            let Some((name, args)) = search_args(a) else {
                seen.clear();
                return true;
            };
            let mut key = args.clone();
            if let Some(q) = args["query"].as_str() {
                key["query"] = json!(q.trim());
            }
            seen.insert((name.to_owned(), key.to_string()))
        })
        .collect()
}

pub(super) const SEARCH_LIMIT: usize = 8;

#[cfg(test)]
pub(super) fn bound_search(out: &mut Value) {
    const LIMIT: usize = SEARCH_LIMIT;
    if let Some(matches) = out.get_mut("matches").and_then(Value::as_array_mut) {
        let count = matches.len();
        if count > LIMIT {
            matches.truncate(LIMIT);
            out["match_count"] = json!(count);
            out["returned_count"] = json!(LIMIT);
            out["complete"] = json!(false);
            out["truncated"] = json!(true);
        }
    }
}
#[cfg(test)]
#[path = "source_scope_tests.rs"]
mod tests;
