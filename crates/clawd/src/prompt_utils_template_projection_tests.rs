use super::*;

#[test]
fn removes_only_scaffold_and_preserves_authored_language_rules_and_version() {
    let source = format!("<!-- version: 7 -->\n## Multilingual Reinforcement\n{EDITOR_SCAFFOLD}\n### zh-CN\n保留真实规则\n### en\nKeep the authored policy.\n");
    let expected = source.replacen(EDITOR_SCAFFOLD, "", 1);
    let projected = project_template(&source);
    assert_eq!(projected, expected);
    assert_eq!(project_template(&projected), projected);
}

#[test]
fn preserves_fenced_examples_with_both_delimiters_and_longer_fences() {
    for fence in ["```", "````", "~~~", "~~~~"] {
        let source = format!("{fence}markdown\n{EDITOR_SCAFFOLD}\n{fence}\n{EDITOR_SCAFFOLD}\n");
        assert_eq!(
            project_template(&source),
            format!("{fence}markdown\n{EDITOR_SCAFFOLD}\n{fence}\n\n")
        );
    }
}

#[test]
fn unknown_comments_inline_literals_and_unclosed_fences_remain_verbatim() {
    for source in [
        EDITOR_SCAFFOLD.replace("optional", "required"),
        format!("quoted {EDITOR_SCAFFOLD}\n"),
        format!("{EDITOR_SCAFFOLD} appended user text\n"),
        format!("```text\n{EDITOR_SCAFFOLD}\n"),
        EDITOR_SCAFFOLD.replace('\n', "\r\n"),
    ] {
        assert_eq!(project_template(&source), source);
    }
}

#[test]
fn repeated_source_fragments_do_not_change_policy_or_placeholders() {
    let part = format!("policy\n{EDITOR_SCAFFOLD}\n__INPUT__\n");
    let source = part.repeat(6);
    assert_eq!(project_template(&source), "policy\n\n__INPUT__\n".repeat(6));
}

#[test]
fn interpolation_preserves_user_and_evidence_literals_identical_to_scaffold() {
    let template = format!("policy\n{EDITOR_SCAFFOLD}\n__USER__\n__EVIDENCE__");
    let payload = format!("用户原文\n{EDITOR_SCAFFOLD}\n");
    let rendered = crate::render_prompt_template(
        &template,
        &[("__USER__", &payload), ("__EVIDENCE__", &payload)],
    );
    assert_eq!(rendered.matches(EDITOR_SCAFFOLD).count(), 2);
    assert_eq!(rendered, format!("policy\n\n{payload}\n{payload}"));
}

#[test]
fn inserted_content_is_never_interpreted_as_template_source() {
    let large = "x".repeat(100_000);
    let user = "__TOOL_SPEC__".repeat(64);
    let result = crate::render_prompt_template(
        "__USER_REQUEST__|__HISTORY__|__TOOL_SPEC__",
        &[
            ("__USER_REQUEST__", &user),
            ("__HISTORY__", "__USER_REQUEST__ __TOOL_SPEC__"),
            ("__TOOL_SPEC__", &large),
        ],
    );
    assert_eq!(
        result,
        format!("{user}|__USER_REQUEST__ __TOOL_SPEC__|{large}")
    );
    assert_eq!(result.matches(&large).count(), 1);
}

#[test]
fn template_slots_preserve_adjacency_unknown_markers_and_repeated_keys() {
    assert_eq!(
        crate::render_prompt_template(
            "中文__A____B__ __UNKNOWN__ ___A__ __B__",
            &[("__A__", "α"), ("__B__", ""), ("__A__", "β")],
        ),
        "中文α __UNKNOWN__ _α "
    );
    assert_eq!(
        crate::render_prompt_template(
            "片段{key}__X__正文",
            &[("", "ignored"), ("{key}", "__X__"), ("__X__", "✓")],
        ),
        "片段__X__✓正文"
    );
}

#[test]
fn normal_interpolation_agrees_with_all_original_planning_slots() {
    for template in [
        include_str!("../../../prompts/layers/overlays/single_plan_execution_prompt.md"),
        include_str!("../../../prompts/layers/overlays/native_action_protocol.md"),
        include_str!("../../../prompts/layers/overlays/native_turn_context.md"),
    ] {
        let slots = [
            ("__USER_REQUEST__", "用户输入"),
            ("__GOAL__", "goal"),
            ("__RUNTIME_OS__", "os"),
            ("__TOOL_SPEC__", "tools"),
            ("__HISTORY_COMPACT__", ""),
        ];
        let expected = slots.iter().fold(
            project_template(template).into_owned(),
            |s, &(key, value)| s.replace(key, value),
        );
        assert_eq!(crate::render_prompt_template(template, &slots), expected);
    }
}
