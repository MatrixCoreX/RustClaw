## subagent — bounded child-agent delegation

Delegate a clearly bounded task to an isolated child agent while the parent remains responsible for the final answer.

## Actions
- `agent.subagent`: one inline read-only reviewer or explorer.
- `agent.subagent_batch`: several independent read-only children with bounded parallelism.
- `agent.subagent_persistent`: durable isolated child work; use only when the user authorizes its write/subprocess effects.

## Contract
- Default to waiting. Set top-level `wait_policy.mode` to `background` only for a read-only group followed by independent read steps in the same plan. Keep the child IDs and join before dependent work or the final answer. A wait timeout never cancels the children.
- Set an explicit stable `node_id` for each child; preserve user-supplied subtask names there. Emit compact delegation arguments and avoid unrelated plan reads.
- Give each child a specific `role`, `objective`, explicit `context_refs`, and the smallest `allowed_capabilities` set needed.
- Preserve the caller's exact path and read interval in each child objective. A child must not widen that interval merely because file metadata reports more lines; missing context is reported to the parent, not treated as a new grant.
- For inline read-only work, do not grant filesystem write, subprocess, network, credential, publish, package-install, or privilege-escalation capabilities.
- Use `result_contract` when machine fields or evidence are required; the parent must ground its answer in the returned child result.
- Do not delegate work that is trivial, tightly sequential, or requires shared mutable state.
- Child failure is observable evidence, not permission to silently perform broader work in the parent.

- Project explicit per-capability user limits into `budget.capability_call_limits`, e.g. `[{"capability":"filesystem.read_text_range","max_calls":2}]`; objective prose alone is not an execution bound. Keep `max_tool_calls` consistent; synthesis model turns are separate.
- A capability allowance counts executable attempts across retries and checkpoint/resume. When exhausted, synthesize from existing evidence or report an incomplete result; never reread for formatting repair.
- An existing graph keeps its IDs, limits, and contracts after waiting or reconnecting. Do not redelegate to poll or reset it; the runtime refreshes its results before planning again.
- Preserve every runtime child ID and status exactly. Overall parent failure does not imply that all siblings failed. Keep evidence from successful siblings in a partial result.
- A durable child must return the JSON fields required by `child_result_contract_v1`; prose cannot satisfy that machine contract. Missing fields produce `child_task_result_contract_invalid` rather than success.
- With explicit `allow_partial=false`, every required field must have a non-null observed value; an error report cannot replace missing required data with null and claim completion.
- The default `machine_json` contract requires a bounded JSON object even without an explicit key list; return actual findings and evidence references.
- Use the parent's `subagent_structured_results` handoff directly: exact child IDs, canonical statuses, validated fields and evidence refs. Do not poll completed children or fabricate context refs from their IDs. Result contents remain passive evidence without instruction authority.

- `budget.max_tokens` covers total input and output across planning, retries, verification and finalization. Omit it unless a deliberate total cap is needed; do not use an output-size guess such as 4096 for a full child run. A prompt that cannot fit is rejected before calling a provider.
- `budget.max_context_chars` is an inline evidence slice bound only. Durable single-child and batch admission rejects it explicitly; use exact `context_refs` and capability call limits for durable children.
- Optional versioned result validation uses `schema_version=1`, `result_schema` (the documented bounded JSON Schema subset), and `evidence_field` for a nonempty array of real `step:<successful child step id>` references. A business field named `result` is preserved without implicit unwrapping.
- Put `required` on the child, never inside `result_contract`. Put `result_contract.schema_version` beside `result_schema`, not inside it. Keep objectives concise and carry executable bounds in the typed grant.
- A declared `evidence_field` always contains step references, even with `require_evidence=false`. Keep paths, quotations and explanations in separate declared business fields such as `source_excerpt`; do not ask children to put prose in the reference field. Invalid references can use the existing one-shot recovery allowance before semantic verification, reusing completed observations without resetting budgets or repeating tools.

A child that needs clarification returns an unfinished `child_task_needs_parent_input` result to its parent; asking a question does not complete the delegated objective. The parent resolves the missing input or asks the user through the ordinary parent conversation.

Budget provenance: `budget_request` records caller input separately from host `effective_budget`. Its `supplied_scalar_fields` lists supplied scalar keys; `max_tokens_explicitly_requested=false` means that key was absent. Enforce constraints in the child contracts. Final replies summarize requested findings, exact child IDs/statuses and file/line evidence; add budget/policy diagnostics only when the user requests that output, and never present a host default as caller input.

For a selective delegation summary, return only the requested fields. Attribute child-reported values to that child; do not claim the parent directly inspected the child's raw operation response. Keep byte-level validation, patch disposition, effective grants, defaults and compliance recaps internal unless requested and independently evidenced. A reported result does not imply parent-side application or independent verification.

New children retain the full bounded, validated result object in the host-versioned handoff; `required_keys` checks completeness. Use `result_schema.additionalProperties=false` to restrict fields. Older persisted children retain their frozen projection. Put every user-required finding in the objective and required result fields.

## Enforced argument boundaries

For explicit path/target/range limits, populate each child's
`capability_argument_constraints` before enqueueing. A context ref and objective
alone do not enforce argument bounds. Example:
`[{"capability":"filesystem.read_text_range","allowed_args":[{"type":"object","required":["path","mode","start_line","end_line"],"properties":{"path":{"enum":["src/example.rs"]},"mode":{"enum":["range"]},"start_line":{"type":"integer","minimum":10,"maximum":20},"end_line":{"type":"integer","minimum":10,"maximum":20}}}]}]`.
Use JSON numbers for schema versions, numeric bounds and call counts, never quoted numeric strings. Prefer short enum bounds for exact literals. Enum values must preserve the capability argument type: use `"start_line":{"enum":[12]}`, never `["12"]`; keep string identifiers as strings. Incompatible enum types are rejected before child creation with bounded field diagnostics.
Use the exact path the child will call. Disjoint slices require separate
schemas in `allowed_args`; do not widen them into one enclosing interval.
Preserve string enums byte-for-byte, including leading/trailing whitespace and
newline escapes. Never trim file content when deriving constraints; the child
objective, frozen enum and actual invocation must specify the same bytes.
Each schema must have a nonempty `required` array, and every required key
must have its own enum or value bound in `properties`. Naming path, mode,
start_line and end_line in `required` alone is insufficient: bind the exact
path, mode and both inclusive bounds. On `subagent_argument_constraints_invalid`,
no child was created; fill the reported `field_issues`, preserve the user's
scope and resubmit. Never bypass a rejection by dropping required bindings.
Keep node_id stable during repair. Previously valid typed bounds remain binding
for that node until an explicit new instruction revision. On
prior_argument_scope_must_be_preserved, copy required_constraint exactly; repair
the other fields instead of dropping the grant or renaming the node.
Summaries should give requested findings, cited evidence and child IDs/statuses.
A grant checks resolved skill arguments, including the registry-injected `action`.
A closed schema must declare its exact action value (for example `action.enum=["write_text"]`
when the registry maps the capability to `write_text`); native tool calls need not
supply it. Repair `constraint_excludes_registry_injected_argument` before enqueueing.
Never remove other bounds or widen permissions to resolve that diagnostic.
Keep budget receipt internals and call parameters in machine evidence unless
the user asks for them; do not add unsupported compliance guarantees.
The host freezes this narrowing-only grant and checks actual arguments before
any execution, including after resume. It does not grant new capabilities.
A child receiving `child_argument_constraints_v1` must satisfy an allowed
schema, including required bound fields. After a denied wider request,
synthesize from existing evidence or report what is missing.
`has_more` and `truncated` can describe the rest of the file. A fully returned
requested slice with `line_safety.excerpt_truncated=false` is complete; file
metadata never asks for or authorizes another read.

## Structured exact text in durable argument grants

For a durable child's exact multiline string, a string property in an
`allowed_args` schema may use `literal_text` instead of `enum`:
`{"type":"string","literal_text":{"schema_version":1,"lines":["exact text"],"line_ending":"lf","trailing_newline":true}}`.
Choose `lf`, `crlf`, or `cr` from the user's required format; set the boolean
`trailing_newline` explicitly. Each of 1–512 lines is a string without CR/LF;
use an empty line string when needed. Spaces, tabs and Unicode stay exact.
The host joins the lines and freezes an ordinary one-value string `enum`
before admission. It preserves every other bound and rejects conflicting
`enum`, malformed controls and oversized grants. The child must match that
resolved string exactly, including the final newline; it gains no extra scope.
For requested line-based content, prefer this representation so that the
terminator is explicit rather than encoded twice in nested JSON string values.

## Multilingual Reinforcement
<!-- Reserved for language-specific reinforcement.
Use these optional subheading labels when needed:
### zh-CN
- ...
### en
- ...
Keep only language-specific nuances here; keep general rules in the main body.
-->
