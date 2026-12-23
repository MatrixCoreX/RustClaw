# Task State and Context

<!-- ai-learning-stage: context-memory -->
<!-- ai-learning-audience: operator,developer -->

<!-- ai-learning-navigation:start -->
Previous: [Security and execution](02-security-execution.md) |
[Architecture index](README.md) |
Next: [Coding and observability](04-coding-observability.md)

<!-- ai-learning-navigation:end -->

A client or HTTP timeout does not by itself terminate a persisted task. Workers
use fenced leases and heartbeats, while resumable work is represented by
checkpoints and machine lifecycle fields.

## Saved workflows

Open **Task management → Workflows** to save a video search and packaging
workflow. The template searches the signed-in account's previous deliveries,
then attaches a ZIP to the packaging step's task report. Edit step inputs to
use other installed, registry-backed capabilities.

A run pins the workflow revision. Each step is a normal authorized task, and
bindings select structured values or immutable artifact references from
successful earlier steps. The supervisor observes terminal task records and
enqueues the next step transactionally. Reusing a start or retry request ID
returns the existing receipt.

A retry keeps completed steps and starts again at the failed step when the
capability is declared safe to repeat. External effects with an uncertain
result require review in the task report. Recurring workflows use the
authorizing account and allow one active run per saved workflow.

## Checkpoint Round History and Output Contracts

`agent_loop_resume_state` retains the recorded `round_traces` alongside the output contract,
completed observations, budgets and side-effect fingerprints. Restoration fills an empty in-memory
round history; applying the same checkpoint again does not append duplicate rounds. An older
checkpoint without these fields remains readable without inventing a history it never recorded.

When present, each trace round distinguishes the planner's `proposed_output_contract` from the
runtime's `effective_output_contract`. Its `decision_envelope` uses the effective contract when
available. A missing optional effective contract is reported as `null` in the trace. Public/persisted trace projections
still obey their size and completeness limits; retaining round history is not an unbounded log or
permission to execute completed steps again.

```mermaid
flowchart LR
    A[Recorded rounds + execution evidence] --> B[Persist checkpoint<br/>round_traces + output contract + budgets]
    B --> C[Recover checkpoint under a new fenced claim]
    C --> D[Restore recorded rounds once]
    D --> E{Checkpoint stage}
    E -->|verification| F[Recheck bound candidate<br/>reuse completed execution evidence]
    E -->|other saved stage| G[Continue the recorded stage]
    D --> H[Bounded journal trace<br/>proposed and effective contracts + decision_envelope]
```

Model-only diagnostic views may encode consecutive records with equal key sets as
`ordered_object_runs_v1` column headers and value rows. Values, order, nulls and
missing fields round-trip exactly; canonical budget reports and journal evidence
remain unchanged. A canonical host context summary can use `host_summary_report_v1`
to carry its prefix, encoded report and original digest. The latest attempt may
reference the identical `LAST_TOOL_OR_MODEL_OUTPUT` value or its recorded bounded
trace excerpt, with a digest and character count. That reference preserves each
operation and does not prove an unrecorded tail; unavailable reference targets
require evidence recovery without replaying completed effects.


## Verification and Authorized Recall

`task_journal.summary` and `trace` expose independent `execution_status` and
`answer_verification` records. Verification has four states: `not_required`,
`passed`, `failed`, and `unavailable`. The record is SHA-256-bound to the candidate
answer. Missing prompts or provider failures are never treated as a pass.
An unavailable provider preserves completed action fingerprints, observations,
budgets and metrics in a verification-stage checkpoint; missing configuration
requires user intervention. Recovery first checks the candidate, evidence,
request and conversation-revision bindings, current authorization and task claim.
Unchanged work resumes answer verification without a planner or tool turn. A
resumed rejection limited to machine fields for answer format, unsupported claims
or audit format permits one answer-only rewrite followed by fresh verification.
The allowance survives checkpoints and restarts; repeated rejection fails without
replaying completed actions. A changed instruction or genuine execution-evidence
gap returns to the agent loop with the latest candidate, structured issue and
completed mutation fingerprints intact, clearing stale delivery drafts.
Typed pre-dispatch admission failures remain execution failures even when they
arrive through the runner's error channel. Finalization preserves completed
sibling observations and reports runtime setup ownership; it cannot turn an
existing target into a request for missing user content.
Provider outages respect the provider's
cooldown, or wait 60 seconds when no cooldown is available. Invalid verifier
responses use candidate-bound counts persisted in the checkpoint: the first two
failures schedule verification-only retries after 2 and 5 seconds; a third leaves
the checkpoint in `needs_user`. Non-retryable errors and malformed retry metadata
also require user intervention. Repeated finalization does not consume another
attempt. Only accepted verification publishes the candidate. Rewritten answers require
explicit acceptance. Private checkpoint clones share an immutable snapshot rather
than copying its full JSON tree.

Confirmed model/API quota exhaustion is terminal rather than recoverable provider
waiting. The task fails with the sole fixed English operational notice from
`configs/provider_failure_notices.toml`; no error composer or model retry runs.
Completed evidence remains available. This exception does not apply to temporary
rate limiting, transport failures, local budgets or resource-capacity waits.

Invalid responses include schema failures and internally contradictory operation
audits, such as an audit claiming success while marking the same observed method
as blocked. The host classifies these as `answer_verifier_response_invalid`;
it does not change an audit boolean to force acceptance. The same candidate-bound
retry counter applies, ending in `needs_user` after exhaustion. A subprocess probe
that successfully records an expected child-test failure is evaluated from the
outer execution receipt and captured child result separately. This distinction
does not turn an actual failed execution or missing method into success.

The UI and CLI show execution, verification and delivery independently. Completed
execution does not imply a verified answer or a delivered channel message.

Plan-verifier notes are separate from failures. Default creation-path anchoring
and preferred-action hints remain visible as `severity=info`, without a failed
action or repair envelope. `blocked_*` codes identify the first genuinely
blocking issue, including shadow evidence in observe-only records. A pending
confirmation remains actionable through `needs_confirmation` and its permission
signal, not a fabricated blocking failure. Round `repair_signals` contain only
blocking issues or confirmation requests; informational notes do not request a
replan or consume a recovery attempt.

Recent execution anchors publish bounded `task-context:v1:<UUID>` references.
The planner may use `task_control.recall_context` to read 1-8 explicit JSON
pointer fields from a prior task's request or capability arguments/data.
`POST /v1/tasks/:current_task_id/context-recall` rechecks the current enabled key,
principal, channel, user/chat IDs, external recipient and conversation. Admin
access does not bypass these conversation checks. Credentials are removed;
missing fields, deleted results and responses above 24 KiB return machine errors.
The result declares `instruction_authority=none` and
`current_execution_evidence=false`: recalled content is not an instruction,
permission grant, or proof that a new action executed.

Stored capability arguments use a separate bounded evidence projection, not the
locator-stripped summary preview. It keeps ordinary paths, public URLs and field
selections, while removing credentials and internal authorization controls.
The `continuation_args_projection` schema version 2 records `truncated` and
`complete_fields`. An intact top-level field can be selected even when another
argument was omitted; an incomplete object, array or whole argument map returns
`context_field_compacted`. Bounds remain 2 KiB, 32 object fields, 16 array items,
512 bytes per string and depth 5. This is redacted retained evidence, not an
unbounded raw argument archive; omitted historical values are never reconstructed
from logs or by replaying the original action.

`/capabilities` is a paged index, with `pagination.has_more` and an opaque
`next_cursor`; `page_size` defaults to 64 and may be 1-64. Follow the exact cursor
with the same field selection and page size. The signed cursor binds the current
task/scope, source snapshot and selection, expires after 15 minutes, and becomes
invalid after a runtime restart. Selected fields beyond the first page can be
read directly; pass `source_digest` to fence them to the observed snapshot.
Each page/read repeats authorization, including the agent scope. Before a
capability stream is compacted for API delivery, task finalization publishes
redacted immutable entries and a SHA-256-bound manifest in the task-owned
canonical-evidence namespace. Normal, failed, checkpoint and seeded-resume paths
use the same publisher. A stale worker claim cannot publish a new reference.
The result keeps only the manifest identity and bounds; index reads load that
manifest, while exact field reads open only the selected entries. Directory-fd
no-follow operations, private permissions and digest checks apply to publication
and reuse. Publication atomically creates the destination only if absent; it
never replaces an existing evidence object. Concurrent identical publishers
verify and reuse the retained object; conflicting content fails explicitly.
Limits are 4,096 entries, 1 MiB per object and 32 MiB per archive;
budget/write failures are explicit unavailable records, not complete histories.
Task-owned deletion removes these objects. Missing or corrupted archived objects
return explicit errors. Earlier histories without a complete archive return
`context_source_compacted`; whole-trace compaction alone does not deny an
unchanged stream whose original checksum still matches.
Absent retained evidence returns
`context_source_unavailable`. Diagnostic logs are not a context data store.
Prior execution summaries expose `prior_context_projection` with preview,
truncation and source-compaction flags plus an authorized discovery reference.
An omitted preview value is not an absent historical value or proof of failure.

An invalid/expired cursor or changed snapshot returns structured, effect-free
`replan_arguments` facts. The loop may rediscover the same source index without
the old cursor/digest, within its existing recovery budget. It must not repeat
the stale call or re-execute the source task. Revoked authorization and missing
or compacted evidence do not grant automatic retry.

Failure state is independent from its presentation. The model may explain a
failure in the user's language or return explicitly requested JSON. Structured
JSON is bounded and checked for credentials, internal payloads and nested error
wrappers; the response-contract validator still applies. Except for the confirmed
API quota exhaustion notice described above, if presentation is
unavailable, the runtime emits a flat public machine record rather than a raw
provider body or fixed language-specific sentence. Completed actions stay
completed and remaining actions stay paused.

### Evidence Used During Finalization

When the current loop has canonical capability results, terminal synthesis and
the observed-output fallback use the same `canonical_capability_evidence`
catalog. Each result retains its ordinal, evidence identity, digest and status,
including early observations and errors. Raw step text cannot replace a
canonical result. Before a model sees a result, retrieval references are verified
and sensitive fields are removed.

The catalog's `model_view_complete` describes the budgeted model view, not whether
an operation succeeded. Oversized filtered data is stored in an immutable
task-owned artifact and exposed through a verified range handle with explicit
partial-view metadata. The model must not invent omitted values; unavailable or
invalid evidence cannot be represented as a complete observation. Artifact-write
failures remain explicit. This catalog is a finalization view, not a replacement
for the separately authorized historical recall API or an instruction to repeat
an operation.

The teaching panel shows the included memory/KB evidence count and pages of 12
items. Each item can reveal its complete source reference and inclusion reason;
the raw machine record remains separately expandable. Changing the task resets
the evidence page, and displayed references are data, not executable links.

```mermaid
flowchart LR
    A[Bounded prior-task reference] --> B[Planner selects explicit fields]
    B --> C[Current actor, conversation, agent and snapshot checks]
    C -->|allowed| S[Retained stream or digest-bound private archive]
    S --> D[Redacted fields or bounded index page]
    S -->|missing, corrupt or over quota| E
    D -->|has_more and signed cursor| C
    C -->|denied or unavailable| E[Structured observation]
    E -->|stale read boundary and bounded recovery| R[Rediscover same source index]
    R --> C
    D --> F[Planner applies current user constraints]
    F --> G[Normal resolver and permission checks]
    E --> F
```

```mermaid
flowchart TD
    A[Conversation input accepted] --> A1[(input receipt + event)]
    A1 --> A2{Active task?}
    A2 -->|no| B[(queued task)]
    A2 -->|yes| A3[Wake the same agent loop]
    B --> C[Return task_id binding]
    B --> D[Worker claim<br/>lease_owner + claim_attempt]
    D --> E[Agent loop or explicit skill]
    A3 --> E
    E --> F{Budget / provider / async state}
    F -->|continue| E
    F -->|confirmed API quota exhausted| Q[Fail with fixed English quota notice]
    Q --> M
    F -->|waiting / background / checkpoint_requeue| G[Persist TaskBudgetSlice + checkpoint]
    G --> H[Release exact worker claim]
    H --> I{Resume due?}
    I -->|no| J[Caller polls same task_id]
    I -->|yes| K[Recovery claims new generation]
    K --> L[Restore observations, artifacts,<br/>side effects, and counters]
    L --> LV{Unchanged verification checkpoint?}
    LV -->|yes| VV[Retry answer verification only]
    LV -->|no| E
    VV -->|passed| M
    VV -->|confirmed API quota exhausted| Q
    VV -->|provider wait / invalid response retries remaining| G
    VV -->|invalid response retries exhausted / non-retryable| N
    VV -->|rejected or instruction changed| E
    F -->|needs_user| N[Persist user-input state]
    N --> J
    F -->|terminal or finished| M[Persist final result]
    M --> J
```

Conversation input state is independent from task lifecycle state. A message
can be accepted before task creation, deferred without running, or withdrawn
before the planner applies it. Ready inputs are ordered by `input_seq` and
become effective only when a durable planner decision records their disposition
and advances the instruction revision. `execution_epoch` fences action dispatch
and terminal presentation; it is not a user-visible task status.

```mermaid
flowchart LR
    A[accepted input] --> B{preparation}
    B -->|ready + auto| C[pending]
    B -->|ready + defer| D[deferred]
    B -->|failed| E[failed preparation evidence]
    C --> F[planner observes ordered batch]
    F --> G{durable disposition}
    G -->|applied| H[revision + epoch advance]
    G -->|needs clarification| I[wait for user]
    C -->|withdraw before apply| J[withdrawn]
    D -->|explicit activate| C
    D -->|withdraw| J
    H --> K[action dispatch claim]
    K --> L[checkpoint / result / delivery]
```

Manual pause has no automatic wake time. Timed waiting and provider/async-job
waiting retain their explicit wake condition. Cancellation applies a stable
input cutoff: earlier pending inputs are preserved as deferred records rather
than silently creating replacement work after the canceled task ends.

Cancellation lifecycle is deliberately more precise than task status:

```mermaid
flowchart LR
    A[cancel accepted] --> B[stop_requested]
    B --> C[adapter / child / process-group request]
    C --> D{runtime cleanup settled?}
    D -->|no| E[requested or acknowledged<br/>terminal delivery fenced]
    E --> D
    D -->|yes| F[cancelled + settled_at]
    F --> G[single terminal delivery]
```

Parent termination projects this lifecycle onto active children. Queued
children with no registered runtime may settle immediately; active children
remain `cancel_requested` until runtime unregistration or reconciliation proves
cleanup. Internal children have no conversation reply owner, so they settle as
machine state without fabricating a user reply item.

Context is assembled from explicit sources with provenance and a deterministic
budget. Memory and knowledge retrieval supply candidates; they do not select a
semantic route.

```mermaid
flowchart TD
    A[Current task and session] --> B[Context builder]
    C[Conversation] --> B
    D[Memory and knowledge index] --> E[Retrieval and use policy]
    F[Goal, journal, artifacts,<br/>coding evidence] --> B
    E --> B
    B --> G[Provenance records<br/>source_ref + reason + scope]
    G --> H[ContextBudgetReport]
    H --> I{Fits budget?}
    I -->|yes| J[Included refs]
    I -->|no| K[Excluded refs + deterministic compaction]
    J --> L[Planner context]
    K --> L
    L --> M[Journal projections<br/>context_budget + context_compaction + memory_trace]
```

After a successful task result is persisted, Agent Runtime stores eligible short-term
turn records and starts preference/fact extraction asynchronously. Durable
preference and fact changes use a structured memory-intent schema. Users can
inspect, expire, or delete the stored records.

Model prompt projection removes the exact unused editor scaffold before user or evidence interpolation. Authored language policy, unknown comments, fenced examples, prompt source metadata, and persisted evidence remain intact.

Planner and verifier views share a lossless codec for equal capability output/extra values. References require equality in both original evidence and the bounded view, stay inside the same result, and preserve canonical hashes and stored evidence. Native response collections may be omitted when inactive; active shape, count, control, and evidence checks remain enforced.

Committed host workspace text writes carry `provenance.write_content_receipt`: the host compares the submitted UTF-8 byte length and SHA-256 with the existing after-snapshot, including literal final LF/CRLF. This adds no file read or write. The verifier compares complete submitted content with the user requirement; a matching receipt attests that write, while explicit independent validation still requires its own evidence. Append, producer-owned lookalikes, unsupported snapshots, and mismatches cannot claim a verified exact replacement.

Terminal child results also project bounded `execution_receipts` from their own retained host journal. Both journal and capability provenance must match the frozen child ID and a successful child step; host write receipts are recomputed from retained snapshots and complete submitted content without additional I/O. The parent receives at most eight receipts within 12 KiB, with explicit omission counts and content included only up to 4 KiB. This attests included committed snapshots, including completed effects before a child failure; it does not prove independent tests, current file state, patch application or the absence of other operations. Child prose and business JSON cannot supply these host receipts. Summaries retain exact opaque references and distinguish child-reported values from host-attested facts.

Valid typed delegation argument restrictions in a rejected plan are retained by logical node and instruction revision. Admission rejects dropping or changing those restrictions before allocating a child or budget; it returns the exact required constraint for repair. This bounded host state survives checkpoint/resume independently of compacted plan arguments. A new explicit instruction revision starts a new repair scope; retained restrictions never grant a capability or authorize execution.

Frozen closed argument schemas also narrow the fields advertised by child native tools, including nested objects and array items. Closed alternatives retain their union of allowed fields; an open alternative remains open. Undeclared native arguments are rejected as a planning schema error before a capability attempt is dispatched. Explicit JSON Schema closure is respected without changing legacy open-object defaults, final child policy enforcement, or attempt budgets.

## Reading a compact report

The journal reports `step_count` separately from the byte-limited `trace.step_results`. Truncation may affect only long strings. Retries and resumed work can produce different event, distinct step and summary counts.

If a download succeeded before delivery stopped, retain the original file and inspect receipts for the outstanding parts. The report reads archived events on demand and shows the last state per step ID without rerunning the task.
