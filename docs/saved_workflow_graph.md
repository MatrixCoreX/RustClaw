# Saved workflow graphs

Existing definitions without a version (or with version 1) remain serial with at most 12 steps. A definition using version 2 supplies a unique ID and an explicit dependency list for each step. The advanced editor accepts the following object. For the workflows API include the same fields in the definition together with its name and optional interval.

```json
{
  "version": 2,
  "steps": [
    {"id":"a","name":"Find","capability":"artifact.search","depends_on":[]},
    {"id":"b","name":"Images","capability":"artifact.search","args":{"kind":"image"},"depends_on":["a"]},
    {"id":"c","name":"Videos","capability":"artifact.search","args":{"kind":"video"},"depends_on":["a"]},
    {"id":"d","name":"Refresh","capability":"artifact.search","depends_on":["b","c"],"join":"all_success"}
  ]
}
```

An optional condition such as `"when":{"from_step":"a","pointer":"/data/output/data/count","equals":1}` compares a scalar with an actual direct dependency output. A missing field stops admission. A mismatch skips the node. Bindings and conditions are restricted to direct dependencies and the data and artifacts subtrees. There are no expressions or loops. The default join propagates skips. Use `all_settled` to allow skipped prerequisites without using their outputs. Neither mode continues through a failure or cancellation.

A run pins its definition and revision. Its graph is bounded to 32 nodes and 64 KiB. One scheduling transaction queues at most four explicitly idempotent, non-publishing synchronous observations that pass the same parallel read policy as agent actions, subject to available queue slots. Mutations run alone. Workers enforce their usual admission and authorization checks. The scheduler waits for the current wave to settle, revalidates the actor, and queues ready nodes. Failed attempts remain in history. Retrying requires the same owner and a fresh request ID. Reusing a request ID returns the existing run. A retry cannot restart a successful node.

The schema addition is additive. Take a normal verified backup before upgrading. Before rolling back to a version without graph support, drain active runs and export version 2 definitions. Disable their schedules and restore the matching pre-upgrade backup in isolation to check compatibility before restoring service. Earlier readers reject graph fields. Do not strip the fields or replay previously applied actions.
