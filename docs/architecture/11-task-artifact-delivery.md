# Task Artifact Delivery

<!-- ai-learning-stage: capabilities-artifacts -->
<!-- ai-learning-audience: operator,developer -->

<!-- ai-learning-navigation:start -->
Previous: [Web entry and core isolation](10-web-entry-security.md) |
[Architecture index](README.md) |
Next: [Browser media discovery](12-media-discovery.md)

<!-- ai-learning-navigation:end -->

Agent Runtime turns successful task output files into authenticated, durable task
artifacts. The browser receives a machine-readable manifest and renders the
right preview or download control without interpreting assistant prose.

## Delivery Flow

```mermaid
flowchart LR
    A[Agent loop]
    X[Tool or skill execution]
    P[Trusted async terminal checkpoint]
    R[Structured task result]
    M[Artifact materializer]
    D[Controlled delivery directory]
    J[Task result artifact manifest]
    C[Communication adapters]
    W[webd session proxy]
    N[Optional nginx]
    U[Browser UI]

    A --> X --> R
    X -->|background completion| P --> R
    R --> M --> D
    M --> J
    R --> C
    J --> W
    D -->|authenticated range stream| W
    W -->|direct deployment| U
    W --> N -->|domain or TLS deployment| U
```

When a task succeeds, `clawd` collects structured local output references,
verifies that every source remains inside the workspace, copies accepted files
into `.agent-runtime/artifacts/delivery/<task_id>/<artifact_id>/`, and adds an
`artifacts` array to the stored task result. Each manifest entry contains a
stable identifier, filename, media kind, MIME type, byte size, SHA-256 digest,
and same-origin download and preview paths.

Dry-run output, paths outside the workspace, directories, missing files, and
files above the configured delivery limit are not exposed. Materialization
failure does not turn an otherwise successful tool or skill execution into a
failed task; it is logged as a structured delivery warning.

An asynchronous capability may finish after the foreground turn has saved a
checkpoint. In that case the terminal worker result remains below the trusted
`async_job_completion_checkpoint` observation instead of being copied into a
stale pre-resume capability result. Artifact materialization and native-channel
delivery use the same decoder, accept only the versioned successful observation,
and then read its structured final result and `deliver_to_user` preference. This
keeps resumed media jobs downloadable without teaching channels to parse prose
or guess checkpoint layouts.

## Partial Channel Delivery Recovery

Multi-part terminal delivery creates an immutable logical part plan: bounded text
chunks and individual media references. The plan binds the original task, actor,
adapter, recipient and content; local files carry streaming SHA-256 checksums.
Each part uses the existing durable dispatch lease and receipt protocol with a
stable part key. Retrying the original authorized delivery skips accepted,
delivered and read parts, and sends only explicitly retryable rejected parts.
Child part records retain provider IDs; only the aggregate parent owns the
provider-message index. Delivery/read callbacks cannot settle an unsent remainder.

A provider rate-limit rejection can be retried. A timeout, invalid acknowledgement,
or expired dispatch lease requires reconciliation instead of blind resend.
Changed/expired local files fail without transmission. These delivery operations
never repeat the original skill or tool action. A service restart retains receipts;
an ambiguous in-flight claim remains `query_required`, not an exactly-once claim.
Task/parent receipt removal cleans the part plan and child receipts.

The async delivery service awaits database claims, receipt reads/writes,
completion and lease renewal on blocking workers. Local artifact rejection uses
the same isolation. This keeps connection-pool waits and SQLite locks off the
async executor without detaching sends or changing receipt authority. Each
renewal is awaited before another starts; a failed or lost renewal stops the
send. Already-started SQL may finish after its waiter is canceled, but it never
sends a message or retries an effect. Durable leases and receipts still govern
the next attempt.

Authorized task queries expose bounded delivery facts and a snapshot digest.
Inspection reads parent, part plan, receipts, claims and manual confirmations in
one SQLite snapshot. At most 128 parts are fetched in a single ordered batch,
with receipt digest verification preserved. Reconciliation reuses its existing
transaction; inspection creates no schema and schedules no delivery work.
The current channel owner can submit an explicit decision through
`POST /v1/tasks/:task_id/delivery/reconcile`. The UI asks for confirmation before
retrying an unknown send and warns about duplicates. Confirmation that the user
received a part is audited as `user_confirmed`, not provider delivery/read proof.
Reconciliation checks the current key and channel binding transactionally, rejects
active sends and stale snapshots, and deduplicates decision IDs. Retry queues the
original part plan through the existing outbox; queued is not delivered. Content
and artifact digest checks still apply. Unknown non-retryable sends stop automatic
outbox polling and wait for reconciliation rather than exhausting a generic retry
budget. Inspection never sends anything and unsupported provider lookup is explicit.

The delivery status comes from actual receipts and outbox state, not task success.
A nonterminal task or real pending outbox entry may show `pending`; an active
outbox lease shows `in_progress`. A terminal task with no receipt or active queue
has `unavailable` delivery evidence. A completed outbox alone is not proof of
provider delivery. Multipart callbacks advance the aggregate parent's proof even
when child send receipts remain `accepted`; genuine delivery/read evidence takes
precedence over an earlier manual confirmation without deleting that audit.

Task details, teaching pages, lists, and grant views are bound to the current
API endpoint, authenticated identity, and latest request. Login epochs also
invalidate old chat history, teaching, control and recording callbacks. AiAPP
request scopes are explicit rather than inferred from a fetch function's identity;
normal renders keep pending work alive. A scope change isolates catalog caches,
stops obsolete polling and prevents replies reaching a replacement frame. The
server task itself is not canceled by stopping a page read. Switching identity or
endpoint clears the old view and discards late responses, including an identity
roundtrip or an old live stream's final query. Periodic refreshes do not overlap
while a slow refresh is pending. Request identifiers use secure random bytes on
LAN HTTP as well as HTTPS; this does not relax private-key transport restrictions.

```mermaid
flowchart LR
    A[Authorized terminal delivery] --> B[Immutable part plan]
    B --> C[Per-part lease and receipt]
    C -->|accepted| D[Skip on retry]
    C -->|explicit retryable rejection| E[Retry this part only]
    C -->|unknown acknowledgement| F[Reconcile without resend]
    E --> C
    D --> G[Aggregate delivery receipt]
    F --> H{Owner decision + snapshot check}
    H -->|received| I[Audit user confirmation, no provider proof]
    H -->|not received + duplicate risk accepted| E
    I --> G
```

## Browser Access

The UI uses these authenticated core routes through `webd`:

- `GET /v1/tasks/:task_id/artifacts` returns the controlled manifest.
- `GET /v1/tasks/:task_id/artifacts/:artifact_id/content` streams content.
- `HEAD` returns metadata without transferring the file.
- A single byte range is supported for audio, video, PDF, and resumable download.

The content endpoint verifies task ownership and resolves only files under the
controlled delivery directory. Responses include a safe content disposition,
content type, ETag, `nosniff`, and range headers. Raster images, audio, video,
and PDF may be previewed inline. Active content such as SVG and HTML is always
downloaded instead of rendered inline.

The browser always calls same-origin `/v1` paths. With standalone `webd`, the
request is proxied directly to loopback `clawd`. With nginx, static UI files are
served by nginx while `/v1` still travels through `webd`, preserving the same
session and authorization boundary. Artifact streams use the long-running
proxy client so a normal API request timeout does not interrupt a large file.

## Communication Adapter Compatibility

Telegram, Wechat, Feishu, Lark, WhatsApp, and other channel daemons retain their
existing native text and media delivery paths. The top-level artifact manifest
is additive: it does not replace `text`, channel message arrays, skill `extra`,
or existing media references. A channel may adopt the manifest deliberately,
but the browser endpoint does not become a hidden dependency of channel
delivery.

This separation lets each channel respect its own upload limits, formatting,
and retry model while the browser keeps authenticated preview and download
semantics. Task history restores only artifact metadata and URLs; binary data is
never persisted in browser local storage.

Messaging daemons are transport adapters, not alternate agent runtimes. A new
adapter owns platform verification, replay protection, binding, attachment
materialization, locale collection, task submission, low-noise activity, and
delivery receipts. Every ordinary bound-user message follows the same path:

`platform event -> verify/deduplicate/bind -> ChannelIngressEnvelope -> durable conversation input -> agent runtime`

The envelope preserves original text and attachment facts. MIME and filename
describe an attachment but do not select a skill or capability. The shared
command catalog is limited to `/help` (`/start` alias), `/key`, `/cancel`, and
`/voicemode` only when central preferences own the complete behavior. For a
bound user, `/run`, `/status`, and unknown slash text remain unchanged ordinary
`ask` input. Skill install, update, enable, disable, and removal must not change
the command catalog digest.

Ordinary channel messages use the same owner-scoped conversation-input receipt
as UI and CLI messages. The first accepted input creates the foreground task;
later inputs bind to that task without creating another terminal-delivery owner.
The channel acknowledges its provider event only after the durable handoff.
Explicit `/cancel` calls the central current-conversation control contract and
may include an exact UUID guard. Invalid command arguments remain ordinary agent
input rather than widening into a bulk cancellation.

```mermaid
flowchart LR
    A[accepted input] --> B[input_id + input_seq]
    B --> C[planner decision<br/>revision + epoch]
    C --> D[action dispatch claim]
    D --> E[tool / skill evidence]
    E --> F{terminal version still current?}
    F -->|yes| G[single task delivery owner]
    F -->|no| H[superseded event<br/>no stale final delivery]
    G --> I[channel receipt / browser history]
```

Acceptance, a cancellation request, and terminal settlement are distinct
machine events. User-visible deterministic control acknowledgements are keyed
i18n messages; runtime routing never parses them. Binary artifacts continue to
use the existing delivery service and authenticated artifact broker.

Adapters preserve ordinary per-peer order while allowing the exact catalogued
`/cancel` command to bypass slow attachment materialization. This bypass is
syntax-based machine control only; natural-language requests do not receive a
transport shortcut. Delivery claims are receipt-driven: an expired dispatch
lease without a platform acknowledgement becomes `query_required`, and a
partially accepted multipart delivery records its accepted prefix instead of
replaying the whole message. WeChat delivery resolves the newest valid inbound
context token at send time, so an expired token is never treated as proof that
the content was not delivered.

Deterministic failures use `ChannelNotice` and public-safe i18n parameters;
raw provider bodies and diagnostics remain operator evidence. A transport uses
native typing when available, emits at most one slow-task notice, deduplicates
progress sequences, and stops progress after terminal state. Locale is pinned
from central preference, platform locale, conversation/request locale, channel
default, then the product-safe fallback. The channel default is not a forced
language for every user.

## Lifecycle And Verification

Deleting a task removes its controlled delivery directory. A background cleanup
pass also removes orphan task directories. Original workspace files remain
owned by the tool or skill that created them.

Automatic task retention applies only to terminal non-conversation tasks with no
pending execution settlement or durable consumer. Queued/running work, unsettled
cancellation, pending/dispatching delivery outboxes, scheduled resume anchors and
child-graph owners/results retain their task rows. Conversation history and the
configured retention periods remain unchanged; age or row pressure is not an
implicit cancellation command. Both retention policies use the same eligibility
predicate and keep deletion batches bounded.

The cleanup and schedule loops await their synchronous database/filesystem ticks
on the blocking pool, with at most one in-flight tick per loop. Queue wait and
execution time are separate structured debug fields (`queue_ms`, `execution_ms`,
`stage`, `success`). This isolates async executor responsiveness; it does not
remove SQLite locks, increase retention limits, or make a started write abortable.

```bash
cargo test -p clawd task_artifact
cargo test -p clawd conversation_history_projects_downloadable_task_artifacts
cargo test -p webd
cargo test -p telegramd
cd UI && node --import tsx --test src/lib/task-artifacts.test.ts src/lib/chat-history.test.ts
```

The checks cover containment, authentication, byte ranges, history restoration,
trusted async terminal results, safe preview policy, the long-running proxy path,
and unchanged channel delivery.

Host-computed source-file integrity evidence (`host_file_integrity`, schema v1) accompanies artifact
bindings in planner observations. URI locator hashes and producer assertions cannot create this
evidence. It describes the observed source bytes only and grants no authority. Large diagnostics
are shortened before artifact identities and explicit machine continuations; bounded artifact
previews report total/returned counts and completeness. Final snapshot publication, ownership and
integrity verification still run through their existing contracts.

## Recovering earlier files

Use `artifact.search` within the account's visible history. The default `artifact.bundle` format is ZIP. Use `format=originals` for individual files. Each reuse checks ownership, path and integrity. An automatic hint requires the same account and conversation, identical text within an hour, no new uploads and an earlier delivery problem. It grants no permission to resend.

| Report | Action |
| --- | --- |
| Pending | Wait for the worker. Reopening a report cannot reset a queued retry's backoff. |
| Needs reconciliation | An interrupted batch may have no individual receipts. Check the original chat. A user acknowledgement is recorded separately from provider delivery proof. |
| Partial failure | Retry only eligible failed parts. Accepted parts are skipped. |
