# audio_transcribe Interface Spec

> This file is managed by `scripts/sync_skill_docs.py`.
> Keep this spec aligned with the audio_transcribe implementation.

## Capability Summary
- `audio_transcribe` previews or converts audio input through the configured STT provider. Use only the configured transcription backend; local configuration is delegated to the isolated optional `local_asr` skill. Remote failure never authorizes automatic local recognition. Oversized or long local files sent to a remote provider are normalized into ordered temporary chunks, transcribed by that same provider/model, and merged before shared transcript review. Local STT keeps the original file and does not use this remote-upload chunker.
- It supports local file path input or public audio URL input, plus optional hints and backend model/vendor selection.
- Successful responses include machine-readable `extra` metadata such as `provider`, `provider_location`, `recommended_capability`, `fallback_recommended`, `model`, `model_kind`, `audio_path`, and `transcription_review`.

## Planner Selection Notes
- For ordinary audio/video transcription, always use `audio.preview_transcribe` before the actual STT call. It reads configuration without reading the source file or contacting a provider.
- If preview returns `provider_location=remote`, use `audio.transcribe`. If it returns `provider_location=local`, use `local_asr.transcribe` so local recognition and its model dependencies stay inside that skill's private environment.
- If the configured remote `audio.transcribe` call fails, use its structured error evidence to explain the failure in the user's language. Do not call local Whisper/FunASR or change provider/model to recover automatically. Local recognition is available when the user selects a local STT configuration.
- For a public video share, `media_download.download` prepares a task-scoped WAV when the structured conversion scope includes audio. Preview and transcribe that exact returned path; do not guess an artifact path.
- Successful remote and local results use the same transcript delivery contract. Plain transcription returns the original recognized text inline and as a UTF-8 text artifact. Set `review=true` only when the current user explicitly requests proofreading, recognition correction, or translation. If review fails, deliver the original result with its unreviewed status.
- Keep the user-provided source in a structured audio field. Do not infer paths or URLs from unrelated prose.

## Actions
- `preview_transcribe`: resolve the input, provider, provider location, model, adapter plan, recommended execution capability, and disabled fallback policy without reading the source file or calling a provider.
- `transcribe`: perform actual configured-provider transcription. Use it after preview selects the remote path. This remains the default when `action` is omitted for protocol compatibility.
- Actual transcription is admitted as a durable long operation instead of the old 120-second whole-process window. Provider request bounds and explicit user cancellation remain active. Remote chunk calls run sequentially to preserve source order and respect the configured provider concurrency limit.

## Parameter Contract
| Action | Param | Required | Type | Default | Description |
|---|---|---|---|---|---|
| preview_transcribe | `audio.path`, `audio_path`, `input_path`, `path`, `file`, `audio.url`, `audio_url`, or `url` | yes | string | - | Source to validate. Missing local files are reported in structured evidence and do not fail preview. |
| preview_transcribe | `vendor`, `model` | no | string | impl default | Provider/model to resolve without credential access or a provider call. |
| transcribe | `audio.path` or `audio_path` or `input_path` or `path` | conditional | string(path) | - | Local audio file path (`audio.path` preferred). |
| transcribe | `audio.url` or `audio_url` | conditional | string(url) | - | Public audio URL. Some native adapters prefer or require URL input. |
| transcribe | `transcribe_hint` | no | string | - | Prompt/hint to improve recognition quality. |
| transcribe | `vendor` | no | string | impl default | Backend vendor selector. |
| transcribe | `model` | no | string | impl default | Backend model selector. |
| transcribe | `response_language` | no | string | task language | Explicit final transcript language. Omit unless the user requests a different language. |
| transcribe | `review` | no | boolean | `false` | Request host transcript review only with explicit current-turn evidence. |

Provide one audio source: local path or URL.

## Config Entry Points
- Main STT config: `configs/audio.toml` -> `[audio_transcribe]`.
- Select the default STT provider/model in `configs/audio.toml`; retain the local Whisper provider as an explicitly selectable option. Automatic local fallback is disabled.
- MiniMax `asr-1.0` uses its native `/speech_to_text` multipart endpoint with `adapter_mode=auto` or `native`. Configure `[audio_transcribe.providers.minimax]` and use `AUDIO_TRANSCRIBE_MINIMAX_API_KEY`; missing provider connection/key fields inherit the main model only when it also uses MiniMax. `adapter_mode=compat` remains available for explicitly configured OpenAI-compatible proxies.
- Configure `AUDIO_TRANSCRIBE_<VENDOR>_API_KEY` in the host runtime environment when the transcription provider differs from the main language model. Supported vendor suffixes are `OPENAI`, `GOOGLE`, `ANTHROPIC`, `GROK`, `DEEPSEEK`, `QWEN`, `MINIMAX`, and `CUSTOM`.
- These optional, usage-scoped credentials are explicitly requested by the package and granted by the base registry. The host secret broker provisions only authorized declared credentials; the process must not inherit arbitrary parent keys. A missing key for an unused vendor does not block other providers or local mode.
- `preview_transcribe` has no credential access. Dedicated STT credentials take precedence; same-provider main-model fallback remains available, but a different provider's main key is never interchangeable.
- Host-selected connection identity distinguishes vendor credentials from protocol aliases. An explicitly enrolled relay owns its matching endpoint's device credential; a shared direct-provider URL alone never overrides a dedicated STT key.
- The MiniMax adapter uploads local audio, requests JSON text, and passes the primary `language` tag as an HTTP header; omitted or `auto` language enables mixed-language recognition. The endpoint does not accept `transcribe_hint`, so that hint is not sent as an unsupported parameter. Main-model transcript review still applies after recognition.
- Remote local-file chunking is configured by `remote_auto_chunk`, `remote_chunk_target_bytes`, `remote_chunk_seconds`, and `max_input_bytes` under `[audio_transcribe]`. Defaults normalize files beyond 20 MiB or 480 seconds to 16 kHz mono PCM WAV chunks. Each chunk must remain below the configured single-request limit. The source file is never modified, temporary chunks are removed after completion or failure, and no automatic provider/model fallback occurs.
- MiniMax's current upstream limit is 500 seconds / 50 MB per audio file. The default remote chunk boundary stays below both limits. See the [official STT API](https://platform.minimax.cn/docs/api-reference/speech-to-text).
- Qwen `qwen3-asr-flash` is available via `/chat/completions` `input_audio` with `QWEN_API_KEY` or `[llm.qwen].api_key`.
- `qwen_chat_models` selects this structured adapter; never infer it from user-language phrases.
- Local whisper.cpp uses the OpenAI-compatible custom provider:
  - set `default_vendor = "custom"`
  - set `adapter_mode = "compat"` and `allow_compat_adapters = true`
  - set `default_model = "local-whisper"` or another configured custom model name
  - enable `[audio_transcribe.providers.custom]` with `base_url = "http://127.0.0.1:8178/v1"`
- Loopback `custom` providers may omit `api_key`; remote providers require one.
- Chinese transcription is supported when the local whisper.cpp server runs a multilingual Whisper model, not an English-only `.en` model.
- For multilingual agents, start whisper.cpp with `--language auto`; the server default may otherwise bias recognition toward English.

## Success `extra` (`status=ok`)
- Preview responses include `action=preview_transcribe`, `status=dry_run`, `dry_run=true`, `provider_call=false`, `filesystem_write=false`, `input_path`, `resolved_input_path`, and `input_exists`.
- `provider`: resolved backend provider name
- `provider_location`: `remote` or `local`, determined from the configured provider endpoint rather than the user request text.
- `recommended_capability`: `audio.transcribe` for remote configuration or `local_asr.transcribe` for local configuration.
- `fallback_recommended`: always `false`; a failed configured backend does not authorize another recognition backend. No fallback capability or fallback input binding is emitted.
- `model`: resolved model name
- `model_kind`: adapter/runtime mode chosen by implementation
- `audio_path`: original local path or URL string actually used
- `outputs`: bounded machine-readable raw STT preview.
- `transcription_review`: on actual success, contains the complete raw STT text, source provider/model, requested response language, correction requirements, and the shared `inline_and_artifact` delivery contract. The protocol `text` field is `AUDIO_TRANSCRIPTION_READY`; the complete reviewed result and its UTF-8 text artifact are synthesized from this structured contract.
- `remote_chunking`: preview-only machine policy showing whether remote chunking is enabled and its byte/time boundaries. It is disabled when the resolved provider is local.
- `chunking`: present on a successful split remote transcription. It records the normalization strategy, original size/duration, ordered segment count, segment time ranges and character counts, and merge order. It never exposes temporary paths.
- `latency_ms`: reserved latency field
- `model_kind=chat_audio` identifies Qwen's compatible `input_audio` request;
  `native` and `compat` retain their provider-adapter meanings.

## Error Contract
- Missing audio source.
- Invalid/unreadable local audio path or invalid URL input.
- Compatible adapters that require local file upload return clear path-related errors.
- Native adapters that require public URL input return clear URL/configuration errors.
- Provider/runtime transcription failures return structured error evidence and `fallback_recommended=false`. Chunk preparation and chunk transcription failures include a machine-readable stage and, for provider failures, the failed chunk index/count. Explain the actual failure using the model; do not automatically invoke local recognition.
- Machine-readable failures use `error_code`, `message_key`, and `retryable` (including invalid input/size/configuration/client/request failures); runtime and UI must not parse `error_text` or expose internal transport markers.

## Request/Response Examples
### Example 1
Request:
```json
{"request_id":"demo-1","args":{"action":"preview_transcribe","file":"recordings/meeting.wav"}}
```
Response:
```json
{"request_id":"demo-1","status":"ok","text":"AUDIO_TRANSCRIBE_PREVIEW","extra":{"action":"preview_transcribe","status":"dry_run","dry_run":true,"provider_call":false,"provider":"qwen","provider_location":"remote","recommended_capability":"audio.transcribe","fallback_recommended":false,"model":"qwen3-asr-flash","model_kind":"chat_audio","input_path":"recordings/meeting.wav","input_exists":false},"error_text":null}
```

### Example 2
Request:
```json
{"request_id":"demo-2","args":{"audio":{"path":"recordings/meeting.wav"},"transcribe_hint":"English technical discussion"}}
```
Response:
```json
{"request_id":"demo-2","status":"ok","text":"AUDIO_TRANSCRIPTION_READY","extra":{"provider":"openai","provider_location":"remote","model":"gpt-4o-mini-transcribe","model_kind":"compat","audio_path":"recordings/meeting.wav","outputs":[{"type":"text","preview":"Transcription: ..."}],"transcription_review":{"required":true,"source":"configured_stt","raw_text":"Transcription: ...","response_language":"request-language","delivery":{"mode":"inline_and_artifact","text_format":"text/plain; charset=utf-8","text_filename":"transcript.txt"}},"latency_ms":0},"error_text":null}
```

### Example 3: preview a local configuration and select local recognition
Request:
```json
{"request_id":"demo-3","args":{"action":"preview_transcribe","audio":{"path":"recordings/chinese.wav"},"vendor":"custom","model":"local-whisper"}}
```
Response:
```json
{"request_id":"demo-3","status":"ok","text":"AUDIO_TRANSCRIBE_PREVIEW","extra":{"provider":"custom","provider_location":"local","recommended_capability":"local_asr.transcribe","fallback_recommended":false,"model":"local-whisper","model_kind":"compat","input_path":"recordings/chinese.wav"},"error_text":null}
```

## AiAPP

The Audio and video transcription AiAPP accepts one audio or video file per job, up to 20 MiB.
The host checks the signed-in account's upload before queuing the job. Video jobs first use the
installed audio extraction capability. Audio recognition uses the configured speech-to-text
backend and displays its transcript directly. Signed-in users can reopen their own jobs,
copy completed transcripts, and download them as UTF-8 TXT. The same history also shows
Agent transcripts owned by the signed-in account when a delivered transcript or a verifiable
legacy inline result is retained. Each record identifies its origin.
