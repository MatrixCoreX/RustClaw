# task_files

Search and bundle delivered files held by the current authenticated user. Search
matches literal text in the task request or filename and returns file metadata
and immutable references. It also works for files delivered through other
channels under the same account.

| Capability | Required | Optional |
| --- | --- | --- |
| artifact.search | none | query, kind, from_ts, to_ts, limit, cursor |
| artifact.bundle | artifact_refs | format (zip or originals) |

Supply a Unix timestamp interval with an inclusive start and exclusive end.
Search defaults to the last 30 days and 24 results. Supply data.next_cursor with
the same filters to see further results. Each item includes the file type and
a reference such as artifact:task/<task-id>/<artifact-id>.

Bundle uses a list of 1–32 explicit references with at most 512 MiB combined.
It verifies each source against its delivery manifest and publishes one ZIP
attachment by default. For redelivery, use format="originals" to attach the verified files separately to the current task without recomputing them. A new request for fresh data requires new evidence. Failure leaves the selected source files intact
and returns a stable error code and message key.

Examples

- Search args `{"query":"穿搭","kind":"video","from_ts":1795478400,"to_ts":1796083200}`
  returns `{"status":"ok","data":{"items":[],"artifact_refs":[],"next_cursor":null}}`
  when there are no matches.
- Bundle args `{"artifact_refs":["artifact:task/36ad983c-b968-4d74-9f55-1348175af78d/a_01"]}`
  publishes `{"status":"ok","extra":{"delivery":{"deliver_to_user":true},"file_count":1}}`
  when the reference is available to the requesting account.
