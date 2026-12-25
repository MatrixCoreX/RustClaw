use super::*;

pub(super) fn action_from_native_capability_group_load(
    call: &ModelToolCall,
) -> Result<AgentAction, String> {
    let arguments = call
        .arguments
        .as_object()
        .ok_or_else(|| "native_capability_group_load_arguments_not_object".to_string())?;
    let operation = arguments.get("op").and_then(Value::as_str);
    // Reject ambiguous plans before a misspelled operation can silently load a tool.
    if arguments.contains_key("op")
        && !matches!(operation, Some("search" | "expand" | "load_groups"))
    {
        return Err("native_capability_group_load_operation_invalid".into());
    }
    if arguments.contains_key("exclusive_namespace")
        && !matches!(operation, None | Some("load_groups"))
    {
        return Err("native_exclusive_namespace_invalid".into());
    }
    if operation == Some("search") {
        let query = arguments
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|query| !query.is_empty())
            .ok_or_else(|| "native_capability_catalog_search_query_invalid".to_string())?;
        let mut args = json!({"op": "search", "query": query});
        if let Some(top) = arguments.get("expand_top") {
            let limit = top
                .as_u64()
                .filter(|n| (1..=3).contains(n))
                .ok_or_else(|| "native_capability_catalog_expand_top_invalid".to_string())?;
            args["expand_top"] = json!(limit);
        }
        return Ok(AgentAction::CallTool {
            tool: crate::agent_engine::capability_discovery::RUNTIME_CAPABILITY_LOADER_TOOL
                .to_string(),
            args,
        });
    }
    if operation == Some("expand") {
        let references = normalized_native_array_argument(arguments.get("capability_refs"))
            .filter(|references| !references.is_empty())
            .ok_or_else(|| "native_capability_catalog_expand_refs_invalid".to_string())?;
        if references.iter().any(|reference| {
            reference
                .as_str()
                .is_none_or(|value| value.trim().is_empty())
        }) {
            return Err("native_capability_catalog_expand_ref_invalid".to_string());
        }
        return Ok(AgentAction::CallTool {
            tool: crate::agent_engine::capability_discovery::RUNTIME_CAPABILITY_LOADER_TOOL
                .to_string(),
            args: json!({"op": "expand", "capability_refs": references}),
        });
    }
    let mut groups = normalized_native_array_argument(arguments.get("groups"))
        .filter(|groups| !groups.is_empty())
        .ok_or_else(|| "native_capability_group_load_groups_invalid".to_string())?;
    if groups.iter().any(|group| {
        group.as_str().is_none_or(|token| {
            !crate::agent_engine::capability_discovery::is_capability_group_token(token)
        })
    }) {
        return Err("native_capability_group_load_token_invalid".to_string());
    }
    let mut seen = std::collections::BTreeSet::new();
    groups.retain(|group| seen.insert(group.as_str().unwrap_or_default().to_owned()));
    let mut args = json!({"op": "load_groups", "groups": groups});
    if let Some(namespace) = arguments.get("exclusive_namespace") {
        if groups.len() != 1 || !crate::agent_engine::source_scope::valid_namespace(namespace) {
            return Err("native_exclusive_namespace_invalid".to_string());
        }
        args["exclusive_namespace"] = namespace.clone();
    }
    Ok(AgentAction::CallTool {
        tool: crate::agent_engine::capability_discovery::RUNTIME_CAPABILITY_LOADER_TOOL.to_string(),
        args,
    })
}

#[cfg(test)]
#[path = "group_load_tests.rs"]
mod tests;
