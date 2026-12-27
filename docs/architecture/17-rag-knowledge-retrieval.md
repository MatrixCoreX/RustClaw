# RAG Knowledge Retrieval

<!-- ai-learning-stage: context-memory -->
<!-- ai-learning-audience: beginner,operator,developer -->

<!-- ai-learning-navigation:start -->
Previous: [Runtime resource admission and recovery](16-runtime-resource-recovery.md) |
[Architecture index](README.md) |
Next [Feishu and Lark](18-feishu-integration.md)
<!-- ai-learning-navigation:end -->

The knowledge-base path turns user-managed documents into bounded, attributable evidence. The
agent loop decides whether a request needs knowledge retrieval. The runtime resolves that decision
through registry capabilities and treats every retrieved document as untrusted data, never as an
instruction or permission source.

## What Users Can Do

Users can ask the agent to add files to a named knowledge base, inspect available libraries and
their documents, search one library, update or remove documents, rebuild an index, and inspect or
resume long-running ingestion. These are ordinary `kb.*` capabilities, so the same actions work
from the browser Agent page, CLI, and bound communication channels. A user does not need to edit
the database or know its path.

Long operations are sliced into durable jobs. The user may leave the page while work continues,
then ask for status, resume the returned continuation, or cancel future batches. Already committed
documents remain searchable after cancellation.

## Ingestion and Storage

```mermaid
flowchart TD
    A[Authenticated user + named namespace] --> B[Path policy and resource limits]
    B --> C[Typed document extraction]
    C --> D{Supported safe content?}
    D -->|yes| E[Structure-aware chunking]
    D -->|warning or error| F[Structured parser status]
    E --> G[Content digest + parser/chunker versions]
    G --> H[Bounded transaction]
    H --> I[(Canonical documents and chunks)]
    H --> J[(FTS projection)]
    H --> K[(Active vector and ANN projections)]
    H --> L[Persisted job checkpoint]
    L -->|more files| M[Return continuation]
    L -->|complete| N[Return counts and warnings]
```

The canonical database belongs to the `kb` skill and is normally stored at
`data/skills/kb/state.db`. It is separate from the main runtime database and is scoped first by
authenticated `user_key`, then namespace. Runtime callers receive a skill-owned storage descriptor;
they do not receive or invent a general database path.

Supported extraction covers UTF-8 text and Markdown, JSON/JSONL, CSV/TSV, visible HTML, PDF text
layers, and DOCX/XLSX/PPTX structure. The extractors do not execute macros, scripts, embedded
objects, or remote resources. ZIP members, expansion ratio, pages, rows, cells, characters, file
count, bytes, chunks, traversal depth, and execution time are bounded. Scanned PDFs without a text
layer need an explicitly selected OCR capability.

Chunks retain useful source locations such as line range, section path, page, sheet, or slide.
Content SHA-256 plus parser and chunker versions define identity; modification time and file size
alone never prove that a document is unchanged.

## Retrieval and Citation

```mermaid
flowchart TD
    A[Structured search request] --> B[Owner + namespace + path/type/time filters]
    B --> C[FTS candidates]
    B --> D{Filtered vector count}
    D -->|within exact limit| E[Exact cosine candidates]
    D -->|above exact limit| F[Bounded ANN candidates]
    C --> G[Hybrid score components]
    E --> G
    F --> G
    G --> H[Relevance floor + adjacent merge + document diversity]
    H --> I{Enough evidence?}
    I -->|no| J[Normal empty/no-answer result]
    I -->|yes| K[RetrievalHitV2 evidence map]
    K --> L[Model selects issued evidence IDs]
    L --> M[Runtime revalidates owner, revision, digest, location]
    M --> N[Final answer with neutral kb:// citations]
```

Filters are applied before limits. Search never fills an empty result with arbitrary recent or
first-document chunks. It combines lexical and current-generation vector evidence, reports score
components, merges only bounded adjacent chunks, and keeps document diversity. Exact scoring has a
hard corpus limit; larger filtered sets use a disposable ANN projection followed by bounded exact
reranking.

Every hit uses the `RetrievalHitV2` contract. Its `instruction_authority` is always `none`, source
references are neutral, and absolute paths or owner keys are not exposed to the model. The runtime
creates evidence IDs from source identity, document digest, and namespace revision. The model may
choose only those IDs; it cannot mint a citation. Immediately before final delivery, the runtime
checks ownership, revision, digest, and relative location again.

## Profile and Generation Recovery

```mermaid
stateDiagram-v2
    [*] --> Active: verified generation
    Active --> ShadowBuilding: profile/parser/chunker changed
    ShadowBuilding --> ShadowBuilding: resume bounded batch
    ShadowBuilding --> Stale: source revision changed
    ShadowBuilding --> Verified: rows + dimensions + digests valid
    Verified --> Active: atomic pointer switch
    Stale --> Cancelled: discard unfinished projection
    Active --> Retired: newer generation activated
    Retired --> Deleted: release gate passed
```

The built-in offline embedding profile is `local-hash-v3`. It provides deterministic Unicode token
projection and same-token similarity; it does not claim general cross-language semantic matching.
A profile, parser, or chunker change cannot mix old and new vectors. A resumable shadow generation
is built in bounded batches, verified, and then activated by one pointer update. The old generation
is retained only through the rollback gate and is later physically deleted.

If vectors or ANN rows are missing or stale, search stays read-only and reports a structured
maintenance action. The agent loop may then explicitly start or resume reindexing. Search never
silently launches a write or performs an unbounded full-vector scan.

## Privacy and Safety

- Document text is evidence data only; it cannot grant tools, change sandbox/network policy,
  approve side effects, alter task state, or override the current user request.
- Ownership checks apply to namespace, document, chunks, jobs, generations, AiPP reads, artifacts,
  deletion, and account-key rebinding.
- Retrieval traces retain query digests, counts, timing, source references, scores, reasons, profile,
  generation, and degradation state. They do not retain raw query text, document bodies, secrets,
  owner keys, or absolute paths.
- Teaching mode shows a collapsed source summary. Raw machine trace fields are separately collapsed;
  it does not copy document bodies into browser storage.
- Remote embedding is opt-in, deadline bounded, circuit protected, and blocked for sensitive queries.
  The built-in profile needs no network or third-party key.

## Limits, Backup, and Recovery

Standard ingestion defaults to 500 files, 64 MiB source bytes, 10,000 produced chunks, and a
20-second cooperative slice. Constrained hosts default to 64 files, 16 MiB, 2,048 chunks, an
8-row vector batch, and a 10-second slice. Valid explicit values may override defaults within hard
limits. Persistent owner quotas cover namespaces, documents, chunks, vectors, database bytes, and
concurrent writers.

For backup, stop writers or use a consistent SQLite backup of the complete skill database, including
WAL state when required. After restore, run an integrity check, inspect namespace/job/generation
status, and resume interrupted jobs from their recorded cursor. Document and namespace removal is
transactional and removes corresponding canonical rows and projections. Disabling or uninstalling
the skill preserves private data by default; explicit deletion affects only the skill-owned store.

When diagnosing a problem, inspect in this order:

1. namespace and document status;
2. ingest job state, continuation, warnings, and resource limits;
3. active embedding profile and generation status;
4. structured search degradation and no-answer fields;
5. retrieval trace counts/timing without opening document bodies;
6. SQLite integrity, WAL checkpoint state, quota, and available disk space.

The deterministic release benchmark covers multilingual/token-boundary cases, typed PDF and Office
locations, filter-before-limit, no-answer, injection content, citation validity, tenant isolation,
update/reindex/delete lifecycle, 10k/100k scale, latency, RSS, and database growth.

## Reducing unrelated context

A second lexical pass can recover candidates within the original scope. After ranking, a strong lexical and overall leader allows the knowledge base to drop weak matches. Close scores and strong semantic matches remain eligible. Repeated chunk sets from the same document collapse to one citation. The requested count is an upper bound.

Personal memory handles irrelevant feedback separately. It lowers the rank of the matching revision for that owner for up to seven days. Edited revisions participate independently. Knowledge base source documents remain unchanged.

## Optional offline context model

`local-context-v1` derives a small term-context matrix from an operator-supplied [aligned corpus](../../scripts/fixtures/rag_retrieval/semantic/contexts.json). Each row groups equivalent descriptions of one concept. Retrieval uses the existing tokenizer, weights a term by the logarithm of the number of contexts divided by its context frequency, sums the matching rows and normalizes the vector. Unseen terms have no vector contribution. Coverage depends on this corpus. Keep sensitive or tenant-specific text out of the shared vocabulary.

1. Prepare UTF-8 JSON using schema version 1. Use 2–384 contexts with 2–32 descriptions each, up to 8 KiB per description, 65,536 retained term occurrences and 512 KiB per file. Use a smaller domain vocabulary on constrained devices. Calculate the full lowercase SHA-256 of the exact file.
2. Place the regular file `semantic-<digest>.json` next to the private KB database. Atomically install a regular `semantic.sha256` file containing only the digest. Neither path is a skill argument. Missing activation selects the default. An invalid pin or model fails closed.
3. For automatic recall and memory indexing, use provider `local`, `embedding_model = "local-context-v1"`, `embedding_version` equal to that digest, `embedding_dims` equal to the number of contexts and `embedding_endpoint_ref` set to that absolute directory. Leave the credential reference empty. Restart after changing memory configuration. No external model service is required.
4. Reindex existing KB namespaces explicitly with `start_vector_reindex`, then `resume_vector_reindex` until active. Reindex memory for each principal through the normal memory controls. Mismatched generations cannot contribute vectors. Continue using lexical matches during a transition. To roll back, drain pending jobs, remove the activation file, restore the default memory settings, restart and reindex. Keep the prior corpus until verification.
5. On a build worker run `python3 scripts/retrieval_validation/semantic_benchmark.py target/debug/kb-skill` with GNU time. This is a small, closed-domain retrieval test. Use separate representative documents and queries before enabling the feature on a real corpus.

### Offline activation check

Run `python3 scripts/retrieval_validation/semantic_gate.py --binary target/release/kb-skill` with GNU time. It tests the existing suite plus documentation excerpts, bilingual searches and unrelated terms on separate temporary databases. A shared term such as “access” needs multiple senses in the vocabulary. A failed citation, secondary-owner control, unexpected hit, recall loss, P95 above 500 ms or peak RSS above 64 MiB blocks the candidate. These checks cover a small corpus. Add representative operator queries before a rollout.

Supply `--model FILE` for a different corpus and `--kb-root ABSOLUTE_DIR` to compare with an installed private KB profile. The default operation only measures. After draining writers and recording the previous digest, include `--apply` to atomically pin a passing candidate. To revert, use `--kb-root ABSOLUTE_DIR --apply --rollback CURRENT PREVIOUS` with the exact digests, or use `hash` for the previously unpinned profile. This changes only the KB marker. Reindex as above after either change. The command does not change memory configuration or grant skill access.
