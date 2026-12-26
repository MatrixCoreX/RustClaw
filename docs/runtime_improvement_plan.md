# Runtime improvement plan and acceptance

[简体中文](runtime_improvement_plan.zh-CN.md)

Keep one active planner for ordinary requests, explicit skill dispatch and existing policy, receipt, recovery and delivery boundaries. Validate each change on a pinned build worker with isolated fixtures. Restore the matching backup only after reconciling writes since that backup.

| Order | Change | Regression evidence to require |
|---|---|---|
| P0-1 | Successful-turn cost and recovery | Missing/zero usage, shards and retries, independent effect journal, delivery and verification counted separately |
| P0-2 | Immutable read history | 4 and 512 entries at 1, 2 and 4 permits, out-of-order merge, rejected steps, checkpoint resume and cancellation |
| P1-1 | [Versioned workflows](saved_workflow_graph.md) | Legacy serial behavior, diamond convergence, conditions, queue limits, retries and permission revocation |
| P1-2 | [Embedded round](architecture/01-agent-loop.md) | Offline example, admission refusal, cancellation, model and storage errors |
| P1-3 | Background read delegation | Durable joins, late and repeated completion, cancellation, budget and failure |
| P1-4 | [Worker stores](task_lifecycle_lease_model.md) | SQLite first, isolated PostgreSQL competition, fencing, verified artifacts, restore and reconciliation |
| P2-1 | [Local semantic index](architecture/17-rag-knowledge-retrieval.md) | Matched corpus, owner separation, citation validation, same-width model switch and rollback |
| P2-2 | Offline checkpoint branch | Source unchanged, new ID, no inherited approval, no live execution, unresolved writes still pending |

## Offline checkpoint branch

Session fork copies session metadata. Session rewind may involve a workspace. Runtime resume proceeds on a live task with authorization and lease checks. Replay fork creates a separate local replay file and never dispatches an operation.

```sh
clawcli replay export TASK_ID --output source.json
clawcli replay run source.json --view checkpoints
clawcli replay fork source.json --checkpoint CHECKPOINT_ID --output branch.json
clawcli replay fork source.json --checkpoint CHECKPOINT_ID --omit-result 1 --output variant.json
clawcli replay run branch.json --json
clawcli replay diff branch.json variant.json --json
```

Export requires authenticated access. Subsequent commands use local files. Keep them private. Fork requires a version 1 checkpoint body, not just an event label. A branch records its source and checkpoint digest, projects recorded results and lists missing evidence and outstanding fingerprints. Omitting a result uses a one-based position and cannot authorize side effects. The output must be new. Inputs and outputs are limited to 16 MiB. Always fork from the original export. A recorded receipt is diagnostic only and grants no live authority.
