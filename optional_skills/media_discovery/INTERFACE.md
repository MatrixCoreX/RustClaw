# media_discovery Interface

## Capability Summary

Run explicitly requested batch, feed, keyword, or continuous background browser collection for Douyin, Xiaohongshu, Kuaishou, Toutiao, Weibo, TikTok, YouTube, and Bilibili. A lone copied share payload or URL whose content should be downloaded and returned now belongs to `media_download.download`, even when it is used as a `seed_urls` input shape; this skill does not provide immediate single-post media delivery. All platforms default to `browser_mode=visible`; pass `silent` only when the user explicitly requests silent or windowless collection. On macOS, use an installed, supported vendor-signed Chrome or Edge with browser-identity-isolated private profiles, never an embedded testing browser or personal cookies. Collection uses conservative platform-specific pacing/rest; it does not spoof UA/proxy or bypass challenges. A visible run keeps the platform window available for login or human verification. An explicitly silent run may open one temporary manual-verification browser; `/` or `/jingxuan` plus the local confirm tab resumes that batch visibly without solving the slider automatically.
Rendered media screenshots, author titles (`title`), and captions (`platform_text`, empty without a distinct caption) are stored in `videos.csv` / `images.csv`. A plain collection has no OCR, model review, or original-media download. If the current user explicitly asks to collect **and** download, set `download_originals=true` on `media_discovery.run_once`. This is for finite batches of at most 20 posts total, counting explicit platform quotas. Keep the natural-language user's topic and filter settings. For Kuaishou, save the exact post’s MP4 when the active browser player exposes it. The runtime passes remaining saved posts to `media_download.download_collection` as exact, deduplicated URLs. Report the collected count and actual download outcomes as soon as the batch ends. A terminal non-retryable result completes the download attempt for those posts. A partial collection still attempts its saved posts. Never generate a new collection just to obtain more download candidates. The Media Discovery AiAPP's Downloads tab shows that run's actual files, individual download outcomes, and source links. The normal Results tab continues to show collection previews. Downloading an original and displaying a preview are independent operations.
Available views, reads, likes, comments, favorites, shares, reposts, coins and danmaku retain platform display precision; verified integer counters also receive exact numeric values. Unavailable fields remain absent. Saved records, CSV and AiAPP retain the same capture-time metrics.
Video covers use an unobscured rendered frame, platform poster, or a Douyin/Kuaishou search tile under `video_covers/`; blank overlay player shots are discarded. Whole-page and login-dialog screenshots never substitute for missing media.
When no count is supplied, a bounded batch targets 10 posts. When no platform is supplied, all supported platforms are selected and those 10 posts are randomly split into positive per-platform limits; the exact allocation is returned in `extra.collection_plan`.

Keyword discovery uses `source_mode=topics` with non-empty `topics[]` in input order. Fill the homepage's visible search field and click its search control; search URLs validate the query rather than bypassing the form. Accept only matching-query rendered results in the same tab or popup, not unrelated homepage recommendations.
Xiaohongshu supports its textarea, search icon and encoded `search_result_ai` query; visible `/search_result/<id>` links retain their query parameters. Kuaishou supports new `.search-container` and older controls with the `/search/` route; clicking a result's visible cover opens its in-page player. When a saved Kuaishou session is present, wait briefly for the site's account toolbar to load before opening a sign-in dialog.
Toutiao keyword collection opens its first-party `so.toutiao.com/search?keyword=...` result page directly. It unwraps only trusted search-result jump links into exact `/article/<id>`, `/video/<id>`, or `/w/<id>` identities; external cards and unrelated numeric analytics fields are rejected. Homepage and `seed_urls` collection also normalize first-party `group/<id>`, mobile video-group, and micro-post thread shares to the same exact identities.
Detail extraction is bound to the requested item ID in `RENDER_DATA`; unrelated recommendations are excluded, while article and micro-post rows preserve the complete body, ordered images, and an exact-content preview when no original image exists.
Weibo home-feed collection uses its public hot feed, while topic collection uses the first-party search page. Desktop `/<uid>/<shortcode>`, mobile `/status/<mid>` or `/detail/<mid>`, and `/tv/show/<scope>:<mid>` routes share one stable item identity. When Weibo redirects search to its sign-in service, the skill reports `login_required` and, in visible mode, continues after the user signs in through the skill-owned browser profile; it does not request or export cookies. Public seed links remain collectable without login, and extraction is scoped to the primary post rather than sidebar recommendations.
TikTok topic collection uses its first-party `/search?q=...` page and accepts only exact `@author/video/<id>` or `@author/photo/<id>` results. YouTube topic collection uses `/results?search_query=...`; `/watch?v=<id>`, `/shorts/<id>`, `/live/<id>`, and `youtu.be/<id>` are normalized to one stable video identity. Both platforms preserve the rendered author title/description and a media-only preview. TikTok's explicit cookie banner is accepted in the skill-owned persistent profile before capture. Login and unrecognized consent barriers are reported structurally; visible mode can hand the same profile to the user, without importing or exporting cookies.
Bilibili topic collection uses the first-party `search.bilibili.com/all?keyword=...` page. `/video/BV...`, `/video/av...`, mobile routes, and direct BV-form `b23.tv` links normalize to one stable post identity. The collector stores the rendered video frame or player poster, title, author caption, publication date, and available interaction counters without downloading the original video.
Rendered covers must uniquely match public post IDs in the page's loaded state; capture is scoped to the active slide and returns to the same results. A blank player uses the rendered search tile as cover. Douyin jingxuan `.search-result-card` `.videoImage` tiles open `modal_id`
overlays, not `/video/{id}` hrefs; title, cover, and `/video/{id}` source bind to that overlay, then close. A blank overlay player is not stored as the cover; the visible search tile is. QR-only login modals are barriers; a sidebar sign-in offer alone is not. A Kuaishou search load-more login control is a login barrier when no remaining identifiable cards exist; collection clicks it to open the QR modal, then waits or hands off to the silent manual window. Incidental JSON on the still-unmatched homepage is not the search document. Visible candidates retain DOM order; every committed record keeps its keyword and actual search URL.
HTTP 404/410 and platform `/404` pages are unavailable posts, not CAPTCHAs. JSON in place of HTML on the matched search document is `unexpected_page_response`, not an empty result. Diagnostics have independent deadlines.
No localized search phrase is parsed by runtime or skill code.
Explicit detail `seed_urls` are collected as the exact requested set and do not expand into unrelated recommendation links from those pages.

Douyin `home_feed` opens the first visible recommendation through its HTTPS detail URL, never the card's desktop-app launcher. Capture that detail, advance using the player's next control or rendered feed, and wait for its identity to change before repeating. Complete an image carousel before advancing; never scrape a card batch from the landing page.

Continuous collection calls `enable`, then its no-argument `run_enabled_once` companion:
a runtime-owned durable job, not a schedule, with bounded batches and randomized rests.
`disable` stops after the current complete post is committed. Each platform has its own
quota, deadline, browser profile and backoff; one platform's waiting/failure does not stop others.
One coordinator adopts newly enabled platforms; duplicate companion calls return `already_running`.
Per-platform counters/retries are in `background_worker.platform_outcomes`; `active_runs` holds
individual leases and `active_run` is an AiAPP aggregate, never an execution lock.

At most one batch owns a given platform. Overlapping `run_once` or `enable`
requests return `run_already_active`; a queued duplicate `enable` for an already
enabled platform returns `collection_already_enabled`. Starting a different
platform is allowed. Browser concurrency is capped by detected system/container
memory: below 4 GiB one platform, 4 to below 8 GiB two, otherwise three. A separate
one-shot caller exceeding available capacity receives `collection_capacity_busy`;
the background coordinator waits for capacity. Multi-platform one-shot requests
queue within this limit, apply `max_items_per_run` separately to each platform,
and return `runs` plus aggregate counts. `partial_collection_failed` retains
all successful and failed platform results instead of hiding partial completion.

Lease rejections are pre-dispatch failures with no side effect. Disabling a
platform atomically prevents future batches and changes a
matching active run to `draining`: the skill finishes the current post, captures
all of its rendered carousel images, commits its records and CSV rows, and then
closes that platform's browser normally; other enabled platforms continue. It
never kills the browser to implement this stop. Locked commits deduplicate by post and image asset,
not title or position; signed CDN variants share identity, distinct gallery images remain separate.
Old single-batch storage is adopted only after old workers become idle;
`storage_upgrade_requires_idle` leaves their state unchanged while they run.

This is an on-demand companion skill with private storage and its own dispatch
queue. It must not block `media_download` manual downloads or explicit image
recognition work handled by another skill.

The package declares an `AiPP` companion using the host-owned
`collection_feed_v1` renderer and `media_collection_v1` read contract. When the
skill is installed, enabled, and bound to the current immutable registry
generation, administrators can review records and covers; each gallery shares one AiPP card,
including retained data, with image switching and downloads. The companion is removed when the skill is
disabled or uninstalled; retained private data remains governed by this
package's storage policy. The package supplies no browser-executable UI code.

The continuous background worker emits one machine-only heartbeat every 15 minutes
while they remain active. The frame uses
`detail_key=media_discovery.background.status` with elapsed time and current
item/video/image/duplicate/failure counts. Runtime persists the frame for UI
task events and projects the same structured snapshot to the originating
communication channel through the unified, idempotent delivery service. The
skill never writes localized notification prose. Explicit one-shot collection does not enable periodic notices.
Finite and continuous starts emit one machine `media_discovery.collection.started` event after lease acquisition. The shared runtime generates the start notice with the model, including actual count/time targets and a natural-language way to stop. Continuous batches never repeat it. The final response uses normal model result delivery, not a second progress notice; failed or partial results must remain visible. Model-unavailable start notices are logged without a canned fallback.

## Planner Selection Notes

- Select this skill only when the current request explicitly asks for a
  collection workflow: batch browsing, home-feed browsing, keyword discovery,
  continuous collection, collection lifecycle control, or CSV
  export. Do not select `run_once` for one copied share or URL that should be
  downloaded and returned to the user now; select `media_download.download`.
- A user request to start continuous collection is a multi-capability workflow:
  1. `media_discovery.enable` with requested platform(s), or no platform for all
     supported platforms, bounded settings, and
     `confirm=true` after policy approval;
  2. no-argument `media_discovery.run_enabled_once` immediately (or
     `already_running` if a coordinator exists).
  In that same start request, never `disable`, never repeat a successful
  `enable`, and never `respond` as if the start were still unknown.
  `disable` is only for an explicit stop; a finite run uses `stop_current`.
- A finite requested count (including 100 or 300) is one `run_once` with that
  `max_items_per_run` and ephemeral config. Do not enable a platform, start
  endless collection, invent a 100-item ceiling, or ask run_once vs continuous.
  Omit time/scroll/image ceilings unless requested. An omitted count defaults to
  10 even with a time limit; pass `max_items_per_run=0` only when the user explicitly
  requests no count limit. Inspect `run.collection_outcome.stop_reason` and actual
  counts. Continuous batches replay visible results, skip saved posts, and rest
  after exhausted or stalled pages. A one-shot batch that inspected the source
  successfully but found only saved posts, or exhausted the source without a
  capture failure, returns `completed_batch` with zero new records; this is not
  an execution failure and does not remove earlier results.
- If the immediately previous assistant reply listed numbered mutually exclusive
  execution choices and the current user message is only that choice index,
  execute it with already-bound platform, topics, and count. Do not re-clarify
  `ambiguous_user_intent` or treat the index as a new item count unless the
  previous reply defined it that way.
- Treat `state=completed_batch` and `run.counts` as the single-platform receipt;
  multi-platform requests return one receipt per platform in `runs` plus `counts`.
  Inspect every receipt's `status` and `error_code`, including partial failures.
  Do not start another batch to verify success or after exporting results.
  Use `status` or `list_runs` for verification. Call `export_results` only when
  the user requests exported files; saving content already makes it available
  in AiAPP. An async job must be polled through its returned runtime handle,
  not started again with altered pacing or other arguments.
- A terminal batch receipt has `run.browser_session_open=false`: its browser is
  closed even when the recorded outcome names a waiting state. Do not claim a
  window is still open or ask the user to use `resume` for a finished one-shot
  batch. A new explicitly requested one-shot is separate from continuous-worker
  pause/resume. Zero new records does not mean pre-existing CSV files are empty.
- `run.searches` records each confirmed search with `platform`, `keyword`,
  `result_url`, a typed `method` (`platform_search_form`, `platform_search_url`,
  or `platform_search_url_fallback`), and `result_ready=true`. This is
  evidence of entering search results, not evidence of saved posts. Missing
  search controls, an unsubmitted search, missing results, and typed browser
  timeouts report `search_control_unavailable`, `search_not_submitted`,
  `search_results_unavailable`, and `browser_timeout`, respectively.
- Search-result posts open via visible links, then return to the same query;
  close a detail popup after capture. Xiaohongshu capture stays in the active
  note container. Failed open/restore reports `search_detail_unavailable` or
  `search_results_restore_failed`. Clipped off-slide images are excluded;
  refreshed link parameters do not change post identity.
- Read capture-time metric values from `extra.model_observation.results[].engagement.metrics`, not just `run.capture_summary.engagement_metrics` names. Report the actual values when requested. The same snapshot is stored in CSV and AiAPP. `result_page.has_more` means use `get_run_results(run_id,offset,limit)` for remaining posts; pagination has no total-result ceiling. This query reads only the calling user's run, without browsing or exporting. Never read private/sandbox CSV paths through filesystem tools, use configuration preview to retrieve results, or recollect to recover already saved values. Gallery images share one result item with `record_count`.
- When asked to collect a finite number of posts or report a batch's items, finish with a consecutive numbered list starting at `1.`, one row per distinct saved post from that batch. Use the current run's result rows and fetch its pages by `run_id` if the inline projection omits rows, even when `result_page.has_more=false`. Status and run-history summaries can verify counts but cannot supply items. Use a different format only if the user asks for it.
- Use `result_page.total` for distinct posts saved and `run.counts` for handled, duplicate, and failed counts. If the batch saved fewer than requested, state the shortfall and observed cause, then number the posts actually available. When none were saved, give the counts and reason without an empty numbered list. Show earlier records separately only when requested. For “latest,” claim publication order only when per-post dates or a verified platform sort support it; otherwise use capture order and state that boundary.
- Explain requested missing metrics using `engagement.availability`, preview `metric_support`, and aggregate `filter_report`: `adapter_unsupported` means the current extractor lacks support, not that the platform has no such metric; `not_applicable` concerns this content type; `not_provided` means the observed source explicitly supplied no value; `not_observed` means this capture could not read it. Do not infer platform-wide absence, authentication restrictions, or zero without evidence. `precision_insufficient` means an abbreviated number cannot establish the requested boundary. Let the model explain the limitation in the user's language; never silently remove or replace the condition. An OR alternative may still qualify. Unsupported mandatory background filters pause that platform instead of opening browsers repeatedly; other platforms continue.
- Report `run.capture_summary.records_saved/captions_saved/covers_saved` and requested `run.counts` from the receipt. Home-feed cards expose only rendered caption/media. `exports.storage=local_persistent_csv` is persistent local files; `delivery_requested=false` means no artifact was sent, not that CSV is absent.
- Read `model_observation.collection_download` for originals saved by the browser. A successful count and bound artifact reference are evidence for the reply. Use the host-provided attachments; do not search local directories for these files. If a required continuation also runs, combine its download counts with the browser's counts.
- Keep the reply within the user's requested report scope. `target_reached` ends collection: remaining seed URLs are unvisited, not nonmatches. Only observed `examined/filtered` counts support rejection claims. Do not add unsupported-metric lists or implementation details unless requested; `adapter_unsupported` never proves the platform does not expose a metric.
- Translate requested numeric thresholds into `engagement_filters`; never put threshold wording inside search keywords. Each condition is `{metric,operator,value}`; `gt` means strictly more than, `gte` at least, `lt` less than, `lte` at most, and `eq` exactly. Convert numerical units such as 万/K to integer thresholds. `all` requires every condition; `any` requires at least one. Global conditions and `platforms.<platform>` conditions both apply. Preserve platform-specific differences rather than applying one platform's threshold to all platforms. Omitted thresholds add no filter.
- Preview returns full normalized per-platform configuration in `extra.model_observation.platform_configs` for model verification; a successful preview requires no duplicate calls to reconstruct nested filters.
- Choose metrics by platform meaning: `views` is video plays/views and `reads` article/post reads. For Douyin/TikTok, requests for 转发/分享/forward/share map to `shares`, NOT `reposts`; that public forward/share counter is supported and must not be reported unavailable because the wrong metric token was selected. Weibo 转发 maps to `reposts`; Toutiao keeps 分享=`shares` and 转发=`reposts` distinct. Xiaohongshu commonly exposes likes/comments/favorites; Bilibili also exposes coins/danmaku. Never substitute likes for plays, a creator's followers for post metrics, or another post's data. If a preview reveals a wrong metric token, correct that token according to these platform meanings and preview again, without weakening the user's numeric condition.
- Only matching posts count toward `max_items_per_run`. Nonmatches are inspected but neither stored nor preview-captured; continue browsing until enough matches, source exhaustion, cancellation or the user's own limit. Missing metrics and ambiguous abbreviated boundaries cannot qualify. Report `run.counts.examined/filtered/filter_unavailable/filter_uncertain` when present; zero matches is a valid outcome, not permission to weaken filters or invent metrics.
- `waiting_for_network_access` / `network_access_restricted` (Xiaohongshu
  `300012`) rejects the current session only, not an IP-wide block. Do not
  infer the cause or start probe batches. Zero saved records is successful only
  for a failure-free `no_new_results` or `source_exhausted` receipt; all other
  empty outcomes remain failures. No login window for a network restriction.
  Continuous workers back off 30 minutes to 6 hours.
- `disable` also requests a graceful drain of a matching active batch. Report
  the returned `lifecycle_state`, `drain_run_id`, and `stop_mode` rather than
  claiming an immediate process termination.
- Do not ask for a topic or URL when the user clearly selected a platform but
  supplied neither: use `source_mode=home_feed`. Never infer a different
  platform.
- When the user asks to search one or more keywords before collecting, pass
  `source_mode=topics` and place those exact search terms in `topics[]`. Do not
  invent a second keyword parameter or translate the terms unless requested.
- Omit `browser_mode` when unspecified: every platform uses `visible`, including
  mixed-platform requests. Pass `silent` only when the user explicitly requests
  silent, background-without-window, or headless collection. Runtime consumes
  structured fields, not localized words, to select a mode.
- Visible runs keep their platform browser available for manual login or human
  verification. Explicitly silent bounded and continuous runs may temporarily
  open one manual-verification browser without changing their saved mode. Closing,
  pausing, or waiting past 10 minutes
  (or remaining `max_run_minutes`) pauses that platform. Bounded `run_once`
  returns `status=error` (`interactive_verification_cancelled`,
  `interactive_verification_timeout`, `manual_verification_not_restored`).
  Tell the user to complete verification; after timeout they waited too long
  and can retry. Continuous workers keep `waiting_for_manual_verification`.
- Randomized pauses, scrolling and rests respect configured interaction bounds. Search results are scrolled into view, hovered, paused on, and opened through normal browser input. A validated TikTok result uses same-origin navigation only when an interaction layer makes the exact anchor unclickable.
  First-party document/fetch/XHR 429 stops the batch, retaining results and HTTP `Retry-After` as `run.retry_after_at`; continuous `retry_not_before` respects it and local backoff. Rate limits, network failures, empty results, and selector drift never become login prompts. A login window is opened only after the platform reports a structural `login_required` barrier and the current operation cannot continue without authentication; challenge verification remains a distinct user-controlled handoff. After the visible window is actually open, the skill emits a machine-only `media_discovery.login.awaiting_user` progress event; the runtime asks its model to notify the originating communication channel and persists the same model-authored notice in UI Agent history. Completion, cancellation, and timeout use separate machine progress states without pretending the task succeeded. Platforms stay isolated; per-profile locale/timezone/window stay fixed.
  Browser/OS/graphics stay native; no challenge bypass or detection guarantees.
- These rules are semantic model guidance. Production runtime and skill code
  must not match fixed Chinese, English, or other-language phrases.

Examples of equivalent intent (documentation examples, not runtime matchers):

- `帮我开始采集抖音` / `Start collecting Xiaohongshu posts` -> enable that
  platform and start its durable background worker.
- `在抖音搜索100条财经内容` -> finite `run_once` (`topics=["财经"]`,
  `max_items_per_run=100`); do not ask run_once vs continuous.
- After a numbered (1)/(2) menu, a user reply that is only that choice index
  executes the selected workflow with already-bound platform/topic/count.
- `停止采集抖音` / `Arrête la collecte de Xiaohongshu` -> disable only that
  platform and drain its current post.
- `Collect a small Kuaishou recommendation batch` -> one bounded Kuaishou
  `home_feed` `run_once`.
- `搜索露营装备并采集小红书内容` -> Xiaohongshu `topics=["露营装备"]`.
- `抖音点赞超过1万，小红书收藏至少500，微博转发超过200，每个平台收集10条财经内容` -> `platforms=["douyin","xiaohongshu","weibo"]`, `topics=["财经"]`, `max_items_per_run=10`, `engagement_filters={"platforms":{"douyin":{"all":[{"metric":"likes","operator":"gt","value":10000}]},"xiaohongshu":{"all":[{"metric":"favorites","operator":"gte","value":500}]},"weibo":{"all":[{"metric":"reposts","operator":"gt","value":200}]}}}`.
- `只要点赞超过1000或评论至少100的微博，且转发至少20` -> `engagement_filters={"all":[{"metric":"reposts","operator":"gte","value":20}],"any":[{"metric":"likes","operator":"gt","value":1000},{"metric":"comments","operator":"gte","value":100}]}`.

## Parameter Contract

| Param | Required | Description |
|---|---:|---|
| `action` | yes | One action listed below. |
| `platform` or `platforms` | no | `douyin`, `xiaohongshu`, `kuaishou`, `toutiao`, `weibo`, `tiktok`, `youtube`, and/or `bilibili`; omission selects all supported platforms. |
| `source_mode` | no | `home_feed` (default), `topics`, or `seed_urls`. |
| `topics` | for topics | One or more exact search keywords, browsed in input order. |
| `seed_urls` | for seed_urls | HTTPS URLs on the selected platform only. |
| `engagement_filters` | no | `{all?: condition[], any?: condition[], platforms?: {<platform>: {all?: condition[], any?: condition[]}}}`; condition = `{metric: views\|reads\|likes\|comments\|favorites\|shares\|reposts\|coins\|danmaku, operator: gt\|gte\|lt\|lte\|eq, value: nonnegative integer}`. All global and matching-platform groups apply before saving. Missing/uncertain counters do not satisfy thresholds. |
| `max_items_per_run` | no | Nonnegative safe integer; 0 means no count limit. Default batch size is 10, including a time-bounded request that omits a count. When platform selection is omitted, this is a total randomly allocated across all supported platforms; a positive total must be at least the platform count so every platform receives work. No fixed business maximum; use the requested count directly. |
| `max_images_per_post` | no | Optional user limit; omitted/0 captures the full gallery, stopping at its actual end or repeated unchanged slides. |
| `max_run_minutes` | no | Optional user deadline in minutes; omitted/0 means no whole-batch deadline. |
| `max_scrolls_per_source` | no | Optional user scroll limit; omitted/0 traverses until target, cancellation, access barrier, or three observations without new results. |
| `download_originals` | no | Boolean for `run_once` only, default false. Use true for explicitly requested downloads in a finite batch of up to 20 posts overall. |
| `rest_min_seconds` | no | Minimum random rest between continuous batches, 5..3600; default 180, 360 for Xiaohongshu, or 300 for TikTok. |
| `rest_max_seconds` | no | Maximum random rest between continuous batches, 5..7200; default 420, 720 for Xiaohongshu, or 600 for TikTok, and never below the minimum. |
| `browser_mode` | no | Omission uses `visible` for every platform. Pass `silent` only when the user explicitly requests silent or windowless collection. An explicit `visible` or `silent` overrides the default for all selected platforms. Preview returns `platform_configs`, plus `config` for a single platform. Resume retains the saved mode. |
| `pacing_min_delay_ms` | no | Lower interaction-delay bound, 200..5000; default 1000, 2400 for Xiaohongshu, or 2200 for TikTok. |
| `pacing_max_delay_ms` | no | Upper interaction-delay bound, 200..8000; default 2800, 5200 for Xiaohongshu, or 5800 for TikTok, and never below the minimum. |
| `confirm` | enable/clear_results | Must be true after runtime approval. |

## Actions

- `capabilities`: report GUI, Chromium, capture mode, and supported platforms.
- `account_status`: return public snapshots for optional `platform` (omitted: all). Read-only local evidence invalidates names when credentials change or lack a private binding; missing/unreadable profiles become unknown, expired credentials lose verified identity. Refresh does not renew `checked_at`, expose credential digests, open browsers or prove server-side session validity. Older Node without SQLite reports unknown.
- `account_logout`: require one explicit `platform` and `confirm=true`; clear only that platform's skill-owned browser sessions, including macOS variants. Preserve browser-environment settings, collected records, previews, exports, configuration, and other platforms. An active run, enabled background worker using the platform, or open browser returns `account_session_busy`; do not cancel or kill it. This is local sign-out, not global provider-session revocation.
- `preview_enable`: validate settings without changing state.
- `enable`: persist per-platform enabled state and return the exact durable
  background companion capability.
- `disable`: disable selected platforms, gracefully drain any matching active
  batch after its current post, and leave other platforms running. The background
  coordinator exits only when all platforms are disabled and their batches finish.
- `run_once`: run one ephemeral bounded batch per platform without enabling
  continuous collection. Omitted platforms select every supported platform and
  randomly split the total item limit; explicit platform selections retain
  independent per-platform quotas. A fresh lease for
  the same platform rejects it with `run_already_active`.
- `run_enabled_once`: no-argument durable companion used after `enable`; keep
  running bounded collection batches with randomized rests until `disable` or
  task cancellation.
- `status`: return platform state, live background worker, live active batch,
  `latest_run`, and result counts. Expired heartbeat records appear only in
  `expired_leases` with `lifecycle_state=heartbeat_expired`; they are not proof
  of a running worker. This read does not erase or rewrite stored history.
- `pause` / `resume`: preserve configuration while pausing/resuming the worker.
- `stop_current`: request a graceful stop after the current complete post,
  optionally restricted to a platform, without disabling the background worker.
- `list_runs`: return paginated recent batch records.
- `get_run_results`: read one calling-user-owned run's stored metric snapshots, with required `run_id` and optional positive integer `limit` (default 20), nonnegative `offset` (default 0). Returns `results`, `result_page.{total,returned,has_more,next_offset}`, counts and filtering diagnostics, without browser/network/export side effects. Unknown/other-user runs return `result_run_not_found`; missing or unsafe actor IDs return `result_actor_required`. It does not expose private paths or other users' records.
- If mandatory thresholds cannot be evaluated by the current adapter, a one-shot run returns `collection_outcome.stop_reason=filter_not_evaluable` with `filter_report`, no browser launch and no examined/filtered posts. Tell the user the actual unsupported metric; do not claim it checked the seed URLs or that the platform itself lacks the metric. Unsupported OR alternatives do not block a supported alternative. Background collection pauses only the affected platform.
- `export_results`: deliver rebuilt `videos.csv` and `images.csv` artifacts.
  Persisted browser video-cover screenshots are copied beside them under
  `video_covers/` and returned as image artifacts.
- `clear_results`: after explicit confirmation, delete collected records,
  exports, diagnostics, stale temporary files, and run history. It refuses to
  run during a live batch and preserves platform configuration plus the private
  browser profile/login state.

## Output Contract

The optional manifest `aipp.account_controls` exposes account status/sign-out through the admin host's normal capability resolver and task path. `extra.accounts[]` uses schema version 1: `platform`, `status`, nullable `display_name`, `checked_at` (Unix seconds), and nullable `session_present`. Status is `verified` (recent first-party self identity), `saved_session` (credentials saved but account unverified), `expired`, `signed_out`, or `unknown`. The reader never equates saved state with a currently valid login, nor uses a post author as the signed-in user. Older profiles remain unverified until new browser evidence is available; the UI shows the last check time.

The host resolves button operations to one unambiguous owned registry action and uses the existing verified `run_skill` worker, without model planning/synthesis. LLM availability is not required. Normal worker permission checks, grants, mutation receipts and runner version pins still apply; ambiguous/changed policy mappings are rejected. Natural-language collection requests keep their ordinary agent execution path.

Each new collected record stores `account_use[]` with `mode=authenticated_browser` only if a first-party request actually attached known login credentials; otherwise `unknown`. A verified name also requires a first-party self-account response. Logout updates current state, not historical snapshots. Partial cleanup returns `account_operation_failed`, `side_effect_applied=true` and `failure_phase=execution_partial`; the old verified identity is invalidated before deletion. Busy/invalid storage fails before cleanup. Public metadata excludes credentials and profile paths. Examples: `{"action":"account_status","platform":"weibo"}` and, after approval, `{"action":"account_logout","platform":"weibo","confirm":true}`.

Every response has an empty `text` and structured
`extra.{schema_version,source_skill,status,action}` so the main model can answer
in the user's language. Errors additionally provide
`extra.{error_code,message_key,retryable}`; runtime logic must not parse
`error_text`.

Browser failures also retain `failure_diagnostic` in the run and response:
the machine stage, sanitized page origin/path, document readiness, and element
counts. The same JSON is kept under private `diagnostics/<run_id>/` with the
configured expiry. Only a bounded numeric platform error code may be retained
from a query; it contains no cookies, full query strings, tokens, or page text.

When `run_enabled_once` remains active for at
least 15 minutes, zero or more `skill_progress` JSONL records precede the final
response. Their `params.notification_delivery=runtime` marker delegates UI and
channel presentation to the host; it does not change success, retry, routing,
or final-result semantics. The host enforces a minimum 900-second delivery
interval and deduplicates each delivery by task and frame sequence.

`videos.csv` columns:

`sequence,global_sequence,platform,browser_mode,source_mode,search_keyword,discovery_source_url,title,platform_text,cover_screenshot_path,cover_capture_source,video_page_url,discovered_at,published_at,publication_text,publication_source,engagement_captured_at,views,likes,comments,favorites,shares,reads,reposts,coins,danmaku`

`images.csv` columns:

`sequence,global_sequence,post_sequence,image_sequence,platform,browser_mode,source_mode,search_keyword,discovery_source_url,title,platform_text,image_url,image_screenshot_path,source_page_url,discovered_at,published_at,publication_text,publication_source,engagement_captured_at,views,likes,comments,favorites,shares,reads,reposts,coins,danmaku`

CSV files use UTF-8 BOM, RFC 4180 quoting, stable order, and spreadsheet formula
injection protection. The private immutable record ledger remains the recovery
source of truth; CSV files can always be rebuilt.

`title` is the author title from the open post. Douyin search-page document
titles are discarded. `platform_text` is a distinct caption when one exists,
otherwise empty; search-result cards and leftover feed text behind a Douyin
overlay are not used. The stored source URL is that overlay post.
A video record and every image belonging to one carousel retain that caption.
Media screenshots are never OCR inputs, and AiAPP exposes no visual-text field.
Collected image screenshots are retained under the skill-owned export directory
and referenced by `image_screenshot_path` so AiAPP can provide authenticated
same-origin downloads without proxying arbitrary remote URLs.

`published_at` is the platform publication date (ISO date or timestamp), obtained
from the current post's date DOM or ID-matched page state/JSON-LD. When only a
relative date label is available, `publication_text` preserves that label as
seen at capture time; `publication_source` records its structural provenance.
Unavailable publication dates remain null, including older records; collection
time, modification time, comments, and dates belonging to other posts are not
substitutes. AiAPP renders three desktop columns, two tablet columns and one
mobile column, and labels publication and collection dates separately.
Engagement includes available views, reads, likes, comments, favorites, shares,
reposts, coins and danmaku from exact post controls and ID-verified first-party
page data. Share and repost counts, and reads and plays, remain distinct. Unknown counters are omitted, not zero-filled;
zero is retained when explicitly provided, and abbreviated counts keep the
platform's display precision. Each metric snapshot carries `captured_at`.
Toutiao's unverified `showCount` is not exposed as impressions. Weibo observes only the current post response already requested by its browser; raw responses, cookies and media tokens are never stored with counters. Rejected posts retain only aggregate filtering counts, without records, media previews or captions.

## Browser and Capture Rules

On macOS, select an installed, vendor-signed Google Chrome or Microsoft Edge
(Chromium major 120 or newer), preferring Chrome. Check metadata and code
signatures before launch; do not fall back to an embedded testing browser.
If neither is available, report `browser_missing` and install a supported
browser through system dependency settings. Keep automation data in this
skill's private per-browser-identity, per-platform profile, separate from
personal browser cookies. A new browser identity may require one platform
login; earlier private profiles are preserved. Linux and Raspberry Pi retain
their existing browser paths and resource limits.

- Each platform pins host locale/timezone and the existing 1280×900 collection window
  in private `browser-profile/<platform>/browser-environment.json`, shared by collection
  and manual verification. OS/architecture changes reinitialize these settings; native
  UA/client hints track browser updates. This is not full fingerprint spoofing.
  Invalid/unreadable state fails with `browser_environment_invalid`/`browser_environment_unavailable`.
- Browser defaults are platform-specific; an explicit mode takes precedence.
  A visible run without a desktop returns `display_unavailable`, never silently
  switching modes. Existing saved modes are preserved when resuming.
- A silent bounded or background run may open the skill-owned persistent browser
  profile when the platform reports `login_required` or `challenge_required`
  and a desktop is available. This window is for manual sign-in/verification
  only. It stays open until the user confirms in the local control tab and the
  barrier clears on the actual blocked search/detail page, then
  retries collection in the originally requested silent mode. Closing or
  timing out pauses that platform; bounded `run_once` then returns `status=error`
  with `interactive_verification_cancelled` or `interactive_verification_timeout`.
  A second silent block is `manual_verification_not_restored` and does not reopen
  a browser.
  Verification retains the requested search keyword or blocked detail URL;
  a ready recommendation homepage is not proof that a search page is accessible.
  Network restrictions, selector drift, rate limits, and ordinary collection
  failures never open an interactive browser. A visible run keeps its
  window open while a user completes the platform challenge, then continues in
  that same run. Verification and feed-readiness waits observe graceful stop.
  The same private profile is reused after login.
- The skill uses one private persistent browser profile per platform. Later
  runs reuse that profile's cookies, local storage, and browser cache; clearing
  collected results preserves this login/session state. The skill does not read
  cookies from unrelated browser profiles or write them to logs/checkpoints.
- Collection and manual-verification windows close through Playwright's graceful
  `Browser.close` path and wait for browser disconnection before the managed
  profile is marked clean. A browser-level close is attempted if context close
  fails; a still-connected browser returns `browser_close_failed`. This prevents
  false crash-restore prompts without clearing cookies, local storage or login state.
- Capture uses screenshots of browser-rendered media elements. It does not
  issue additional requests for original images and does not present this as a
  mechanism for bypassing anti-automation controls.
- Capture checks for login/verification barriers and samples element occlusion
  before and after each screenshot. Rejected temporary screenshots are removed,
  never committed as previews. A visible Xiaohongshu run waits for manual login
  if the login modal appears during collection; silent runs report the barrier
  through the existing handoff flow. Occlusion sampling is not a guarantee
  against every transient overlay or future platform layout change.
- TikTok cookie consent is dismissed only through explicit structural controls.
  The skill selects only an explicit accept-all/allow-all action, waits for that
  action to disappear, and persists the choice in TikTok's private browser
  profile. It never guesses by button order. If no explicit acceptance action
  can be identified, collection stops instead of committing an obscured preview.
- Image capture waits up to ten seconds for the browser-loaded image to finish,
  without issuing its own image request. Broken or still-unloaded media returns
  `media_not_ready`, not a placeholder preview. A visible manual verification
  requires two consecutive clear observations before collection resumes.
- A visible, unobscured platform video frame is the preferred cover; a
  platform-specific rendered poster is the fallback. If the page already
  autoplayed, the captured frame is not represented as the encoded timeline's
  exact frame zero. If neither trusted element is available, the result has no
  preview rather than a whole-page fallback. Duplicate items never replace an
  existing persisted cover. Covers and image screenshots are stored for preview
  only and never sent through OCR or model text review. Text comes from the
  platform's rendered title and author-caption fields.
- Login challenges, access denial, and rate limiting produce structured waiting
  or failure states. The skill never bypasses them.

## Error Contract

Errors use `extra.{schema_version,source_skill,status,error_code,message_key,retryable}`.
Stable examples include `display_unavailable`, `browser_missing`, `browser_close_failed`,
`login_required`, `challenge_required`, `interactive_verification_cancelled`, `interactive_verification_timeout`, `manual_verification_not_restored`, `network_access_restricted`, `rate_limited`, `selector_drift`,
`no_items_collected`, `screenshot_obscured`, `media_not_ready`,
`platform_unsupported`, `platform_allocation_too_small`, `source_scope_empty`, `run_already_active`,
`collection_already_enabled`, `collection_capacity_busy`, `partial_collection_failed`,
`run_lease_lost`, `worker_lease_lost`, `storage_upgrade_requires_idle`, and `storage_lock_timeout`.
`error_text` is a human fallback and must never drive routing or retry logic.

## Request/Response Examples

```json
{"action":"enable","platform":"douyin","source_mode":"home_feed","rest_min_seconds":180,"rest_max_seconds":420,"confirm":true}
```

```json
{"action":"enable","platform":"xiaohongshu","source_mode":"topics","topics":["AI agent","机器人"],"confirm":true}
```

```json
{"action":"run_once","platform":"douyin","source_mode":"topics","topics":["AI agent"],"max_items_per_run":5,"browser_mode":"visible"}
```

```json
{"action":"disable","platform":"douyin"}
```

```json
{"action":"export_results"}
```

```json
{"action":"clear_results","confirm":true}
```

An exported video row may contain:

```json
{"source_mode":"topics","search_keyword":"AI agent","discovery_source_url":"https://www.douyin.com/search/AI%20agent","cover_screenshot_path":"video_covers/douyin_123.png","video_page_url":"https://www.douyin.com/video/123"}
```
