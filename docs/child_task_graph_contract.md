# Durable Child Task Graph Contract

Agent Runtime persists planner-authorized subagent work as a task graph. The graph is
an execution contract, not a semantic router: the model proposes roles,
objectives, dependencies, and structured scope, while the runtime validates and
enforces trusted role policy, permissions, ownership, readiness, and lifecycle.

## Child budgets

By default each child inherits the host allocation. A short answer still requires the full input prompt and room for the model response. Use `budget.max_tokens` only for an explicit total limit that covers all attempts and verification. A read limit belongs in `budget.capability_call_limits`. Durable tasks use `context_refs` for context selection. The host still enforces permissions and explicit limits before any model call.

## Correcting argument types

If the proposed scope uses a string for an integer field, admission rejects it before starting any child. For unambiguous integers the planner receives the affected paths and a typed example. The planner must preserve the intended limits and resubmit for validation. Three consecutive rejections with the same enum type diagnostics in a single instruction revision end automatic repair. A new instruction revision starts a fresh count.

For a whole-file read restricted only by path, bind the exact path and let the child choose how to read it. Adding an arbitrary line limit can hide the requested value. Preserve all specified ranges and previously imposed restrictions. A rejected numeric bound can carry a typed example for the planner. The host never applies that suggestion automatically.

## Reviewing read-only results

For a parallel check, ask each child for the value and a short supporting extract. The parent checks both against the requested source before answering. It reads the source again if evidence is missing, inconsistent or stale, or if an independent check is required.

The planner receives `read_only_child_review_v1` only for a complete, untruncated handoff from the current parent. Every child must have a distinct matching ID, a successful read-only result, recorded tool use, a structured payload and its own result reference. This hint confirms that reports are available. The parent still checks their contents and all existing verification rules apply.

## Persisted Records

- `child_task_graphs` stores the parent task, schema version, graph status, and
  maximum parallel children.
- `child_task_graph_nodes` stores each child task ID, trusted role token,
  required flag, readiness, permission and merge policies, owned workspace
  paths, budget, model/tool policy, result contract, and versioned steering.
- `child_task_graph_edges` stores declared and runtime-added dependencies.

Graph and child task rows are admitted in one SQLite transaction. Admission
rejects missing nodes, self-dependencies, cycles, invalid workspace paths, and
untrusted role or permission combinations.

## Readiness And Ownership

Node readiness uses stable machine states:

- `ready`
- `blocked_dependency`
- `blocked_capacity`
- `running`
- terminal task states such as `succeeded`, `failed`, `timeout`, or `canceled`

The queue claims only ready nodes. A required predecessor failure cancels
dependent work; an optional failure does not automatically fail unrelated
nodes. Capacity and dependency changes are reconciled after every terminal
transition.

Write-enabled children must declare workspace-relative `owned_paths`. Missing
ownership is normalized to the workspace root. Equal or ancestor-overlapping
paths are serialized with a deterministic edge; disjoint isolated worktree
writers may run concurrently. Patch admission rechecks every changed file
against the persisted ownership record and rejects stale, missing, or
out-of-scope ownership.

## Roles And Policy

Trusted role definitions live in `configs/agent_guard.toml`. A definition binds
the role token to a role family, default and allowed permission profiles,
result-contract requirements, and optional model/tool policy. The model may
select a trusted token but cannot create permissions or widen policy.

Each persisted node records its effective role, permission, budget, model/tool
policy, merge policy, and result contract. Runtime code must not match user
language to choose a role.

## Restart, Retry, And Control

- Startup reconciliation derives node readiness from authoritative task rows.
- An expired child claim is requeued and receives a newer claim generation on
  its next claim.
- Retrying a terminal child creates a new task/node and transactionally rewires
  incoming and outgoing graph edges.
- Pause/resume input can record a compare-and-swap steering directive with
  checkpoint, trigger, user input, and structured constraints.
- Parent failure, timeout, or cancellation cancels unfinished children and
  closes the graph with a machine status.

## Events And Results

The runtime emits versioned `subagent_graph` snapshots on the parent task and
`subagent_node` snapshots on child transitions. A graph snapshot contains:

- parent/child task IDs and dependencies;
- readiness, role, required flag, permissions, ownership, and merge policy;
- budget, model/tool policy, result contract, and steering version;
- child status, structured result, evidence/artifact/patch/findings refs;
- token/cost usage when reported.

CLI event/replay commands preserve these payloads. The UI task trace presents a
compact graph or node summary and keeps raw JSON behind progressive disclosure.
Consumers must use these machine fields and must not parse child prose to infer
readiness, success, permissions, or merge eligibility.

### Parent-scoped patch references

For child patch actions, `child_task_id` accepts the complete observed ID or a host-issued `child_node:<node_id>` reference. The short form resolves an exact, unique node from the frozen child contract within the current parent and the same read transaction as ownership checks. Missing, ambiguous and malformed references are rejected; complete IDs are never fuzzy matched. Graph snapshots and resumed parent observations expose `child_task_ref` from the host contract, never from child business output. Ambiguous short references are omitted. Patch hashes, ownership, confirmation, checkpoints and cleanup retain their existing validation.

## Reports and branch retries

A failed required branch leaves an open obligation. Identify gaps from optional branches when reporting partial results. Before a permitted retry, check current state and dependencies within the original scope. Retain completed siblings and prevent duplicate starts. Count actual requests once and keep aggregate parent totals separate from child usage.
