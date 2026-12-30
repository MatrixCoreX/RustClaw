#!/usr/bin/env python3
"""Guard the persisted child-task DAG, trusted roles, and ownership boundary."""

from __future__ import annotations

import argparse
import re
import sqlite3
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]

REQUIRED_TOKENS: dict[str, tuple[str, ...]] = {
    "migrations/001_init.sql": (
        "CREATE TABLE IF NOT EXISTS child_task_graphs",
        "CREATE TABLE IF NOT EXISTS child_task_graph_nodes",
        "CREATE TABLE IF NOT EXISTS child_task_graph_edges",
        "owned_paths_json",
        "steering_version",
    ),
    "crates/clawd/src/repo/child_task_graph.rs": (
        "prepare_child_task_graph",
        "ensure_acyclic",
        "path_ownership_serialization",
        "record_child_graph_terminal",
        "record_child_graph_steering",
        "replace_child_graph_node_for_retry",
        "reconcile_child_task_graphs_after_restart",
        "terminate_parent_graph_children",
    ),
    "crates/clawd/src/repo/tasks.rs": (
        "LEFT JOIN child_task_graph_nodes graph_node",
        "graph_node.readiness='running'",
        "graph_node.readiness='ready'",
        "eligible_graph_node!()",
        "mark_child_graph_node_running",
        "terminate_parent_graph_children",
    ),
    "crates/clawd/src/repo/child_patch.rs": (
        "load_and_validate_graph_ownership",
        "child_patch_graph_node_missing",
        "child_patch_path_ownership_mismatch",
    ),
    "crates/clawd/src/agent_runtime_contract.rs": (
        "SubagentRoleDefinition",
        "load_subagent_role_definitions",
        "allowed_permission_profiles",
        "trusted_config_can_define_role_without_rust_branch",
    ),
    "crates/clawd/src/worker/runtime_support/stale_recovery.rs": (
        "stale_child_requeue_result_json",
        "child_claim_requeued",
        "lease_owner = NULL",
        "claimed_at = 0",
    ),
    "crates/clawd/src/repo/child_task_graph_tests.rs": (
        "graph_rejects_cycles_and_missing_dependencies",
        "disjoint_writers_are_ready_and_overlapping_writers_are_serialized",
        "restart_reconciliation_uses_task_rows_to_release_successor",
    ),
    "crates/clawd/src/repo/tasks_tests/child_graph.rs": (
        "dependency-blocked writer must not be claimed",
        "parent_failure_cancels_unfinished_graph_and_publishes_snapshot",
    ),
    "crates/clawd/src/skills/builtin_child_task_patch_tests.rs": (
        "persisted_path_ownership_blocks_out_of_scope_child_patch",
    ),
    "configs/agent_guard.toml": (
        "[agent.subagents.role_definitions.writer]",
        'default_permission_profile = "local_worktree"',
        'allowed_permission_profiles = ["local_worktree"]',
    ),
}

FORBIDDEN_TOKENS: dict[str, tuple[str, ...]] = {
    "crates/clawd/src/agent_runtime_contract.rs": (
        "enum SubagentRole",
        "parse_token(value",
    ),
    "crates/clawd/src/repo/child_task_graph.rs": (
        "user_text",
        "request_text",
        "Regex::",
    ),
}


def claim_graph_contract(source: str) -> list[str]:
    """Run the Rust claim queries against a private, disposable SQLite fixture."""
    predicate = re.search(r'macro_rules! eligible_graph_node\s*\{\s*\(\)\s*=>\s*\{\s*"([^"]+)"', source)
    if not predicate:
        return ["missing_graph_predicate"]
    # Require the same guard in the preselection and the transactional UPDATE.
    # A race can change readiness or consume the last free slot in between.
    queries = re.findall(
        r'concat!\(\s*"(SELECT task\.task_id[^"]+|UPDATE tasks[^"]+)"\s*,\s*'
        r'eligible_graph_node!\(\)\s*,\s*"([^"]*)"\s*\)',
        source,
    )
    if len(queries) != 2 or not queries[0][0].startswith("SELECT") or not queries[1][0].startswith("UPDATE"):
        return ["missing_graph_claim_guard"]
    select, update = [left + predicate[1] + right for left, right in queries]
    cases = [
        # readiness, host pressure, other running siblings, eligible
        ("blocked", 0, 0, False), ("failed", 0, 0, False), ("ready", 0, 2, True),
        ("ready", 1, 1, True), ("ready", 1, 2, False),
        ("ready", 2, 0, True), ("ready", 2, 1, False), ("running", 2, 1, True),
    ]
    db = sqlite3.connect(":memory:")
    try:
        db.executescript("""
            CREATE TABLE tasks(task_id TEXT PRIMARY KEY, user_id INTEGER, chat_id INTEGER,
                user_key TEXT, channel TEXT, external_user_id TEXT, external_chat_id TEXT,
                kind TEXT, payload_json TEXT, claim_attempt INTEGER, status TEXT,
                created_at TEXT, updated_at TEXT, result_json TEXT, lease_owner TEXT,
                claimed_at INTEGER, lease_expires_at INTEGER);
            CREATE TABLE child_task_graphs(parent_task_id TEXT PRIMARY KEY, max_parallel INTEGER);
            CREATE TABLE child_task_graph_nodes(child_task_id TEXT PRIMARY KEY,
                parent_task_id TEXT, readiness TEXT);
            INSERT INTO child_task_graphs VALUES ('parent', 3);
            INSERT INTO tasks(task_id, user_id, chat_id, channel, status, created_at, claim_attempt)
                VALUES ('candidate', 1, 1, 'ui', 'queued', '1', 0);
        """)
        for readiness, pressure, siblings, expected in cases:
            db.execute("DELETE FROM child_task_graph_nodes")
            db.execute("UPDATE tasks SET status='queued', claim_attempt=0")
            db.execute("INSERT INTO child_task_graph_nodes VALUES ('candidate','parent',?)", (readiness,))
            db.executemany("INSERT INTO child_task_graph_nodes VALUES (?, 'parent', 'running')",
                           [(f"sibling-{i}",) for i in range(siblings)])
            picked = db.execute(select, {"pressure": pressure}).fetchone() is not None
            # Also try claiming an already selected candidate after a change in eligibility.
            params = {"1": "candidate", "2": "1", "3": "worker", "4": 1, "5": 20,
                      "6": 1, "7": 0, "pressure": pressure}
            claimed = db.execute(update, params).rowcount == 1
            if (picked, claimed) != (expected, expected):
                return [f"graph_claim_mismatch:{readiness}:{pressure}:{siblings}:{picked}:{claimed}"]
    except sqlite3.Error as exc:
        return [f"invalid_graph_claim_sql:{exc}"]
    finally:
        db.close()
    return []


def scan_texts(texts: dict[str, str | None]) -> list[str]:
    findings: list[str] = []
    for rel_path, tokens in REQUIRED_TOKENS.items():
        text = texts.get(rel_path)
        if text is None:
            findings.append(f"missing_or_unreadable:{rel_path}")
            continue
        for token in tokens:
            if token not in text:
                findings.append(f"missing_token:{rel_path}:{token}")
    for rel_path, tokens in FORBIDDEN_TOKENS.items():
        text = texts.get(rel_path)
        if text is None:
            findings.append(f"missing_or_unreadable:{rel_path}")
            continue
        for token in tokens:
            if token in text:
                findings.append(f"forbidden_token:{rel_path}:{token}")
    return findings


def read_repo_texts() -> dict[str, str | None]:
    paths = set(REQUIRED_TOKENS) | set(FORBIDDEN_TOKENS)
    output: dict[str, str | None] = {}
    for rel_path in paths:
        try:
            output[rel_path] = (ROOT / rel_path).read_text(encoding="utf-8")
        except (FileNotFoundError, UnicodeDecodeError):
            output[rel_path] = None
    return output


def minimal_good_texts() -> dict[str, str | None]:
    texts = {
        rel_path: "\n".join(tokens)
        for rel_path, tokens in REQUIRED_TOKENS.items()
    }
    for rel_path in FORBIDDEN_TOKENS:
        texts.setdefault(rel_path, "")
    return texts


def run_self_test() -> None:
    good = minimal_good_texts()
    assert not scan_texts(good)

    missing = dict(good)
    missing["crates/clawd/src/repo/tasks.rs"] = "mark_child_graph_node_running"
    assert any("graph_node.readiness" in item for item in scan_texts(missing))

    regressed = dict(good)
    regressed["crates/clawd/src/agent_runtime_contract.rs"] += "\nenum SubagentRole"
    assert any("forbidden_token" in item for item in scan_texts(regressed))
    source = (ROOT / "crates/clawd/src/repo/tasks.rs").read_text(encoding="utf-8")
    assert not claim_graph_contract(source)
    assert claim_graph_contract(source.replace("graph_node.readiness='ready'", "graph_node.readiness='blocked'"))
    assert claim_graph_contract(source.replace("eligible_graph_node!()", "true", 1))
    assert claim_graph_contract(source.replace("occupied.readiness='running'", "occupied.readiness='ready'"))
    stale_update = source.replace("graph_node.child_task_id=?1", "graph_node.child_task_id='missing'")
    assert claim_graph_contract(stale_update)[0].startswith("graph_claim_mismatch:")
    print("CHILD_TASK_GRAPH_CONTRACT_SELF_TEST ok")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        run_self_test()
        return 0
    texts = read_repo_texts()
    findings = scan_texts(texts)
    findings.extend(claim_graph_contract(texts.get("crates/clawd/src/repo/tasks.rs") or ""))
    if findings:
        print(f"CHILD_TASK_GRAPH_CONTRACT_CHECK findings={len(findings)}")
        for finding in findings:
            print(finding)
        return 1
    print("CHILD_TASK_GRAPH_CONTRACT_CHECK findings=0")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
