# Managed LLM Relay

Standalone OpenAI-compatible chat relay. It keeps the upstream provider credential on the server,
admits devices by Slot 0 public key, automatically issues a unique credential after one signed
challenge, and persists per-device UTC-day usage in its own SQLite database.

## Security model

- The process binds to `127.0.0.1:8796` by default. nginx is the public TLS boundary.
- Preconfigured devices and self-service devices prove possession of a P-256 signing key.
  New self-service devices get chat, model listing and quota access only.
- Raw relay keys are returned once to the enrolling device and are never stored. SQLite stores the
  Slot 0 public key, key ID, and an HMAC-SHA256 digest protected by `RELAY_KEY_PEPPER`.
- The default allowance is 100 dispatched upstream requests per device key per UTC day.
- `/v1/models` and `/v1/quota` require authentication but do not consume model-call allowance.
- Request bodies, responses, credentials, and tool arguments are not written to relay logs.
- The nginx origin audit log records request IDs, paths, timing, source addresses, and AOP status,
  but excludes query strings, cookies, authorization headers, and request bodies.
- Caller-provided upstream URLs, headers, credentials, and unknown routing fields are rejected.
- Both buffered and streaming upstream responses have a strict byte limit so a provider or proxy
  cannot force the relay to retain unbounded response data.
- Every persisted upstream reservation is protected by a drop guard. Client disconnects, cancelled
  handler futures, upstream errors, and interrupted streams settle the attempt and release its
  per-device concurrency slot; process startup also reconciles attempts interrupted by a crash.
- nginx exposes only `/health` and `/v1/*`; readiness details and administration routes remain on
  the loopback listener. Forwarded client-address headers are removed at this trust boundary.

## Required environment

```text
RELAY_KEY_PEPPER=<at-least-32-random-bytes>
RELAY_DATABASE_PATH=/var/lib/llm-relay/relay.db
RELAY_LISTEN_ADDR=127.0.0.1:8796
RELAY_UPSTREAM_BASE_URL=https://api.minimaxi.com/v1
RELAY_UPSTREAM_API_KEY=<server-side-provider-key>
RELAY_UPSTREAM_MODEL=MiniMax-M3
RELAY_UPSTREAM_VENDOR=minimax
RELAY_PUBLIC_MODEL=minimax
RELAY_REQUESTS_PER_DAY=100
RELAY_AUTO_DEVICE_LIMIT=0
RELAY_REQUIRE_ANDROID_PROOF=false
ANDROID_VERIFIER_SOCKET=/run/android-proof/verify.sock
RELAY_REQUESTS_PER_MINUTE=20
RELAY_TOKENS_PER_DAY=100000000
RELAY_MAX_TOKENS_PER_REQUEST=16384
RELAY_MAX_INFLIGHT=16
RELAY_MAX_INFLIGHT_PER_KEY=4
RELAY_UPSTREAM_TIMEOUT_SECONDS=180
RELAY_MAX_REQUEST_BODY_BYTES=52428800
RELAY_MAX_UPSTREAM_RESPONSE_BYTES=16777216
```

Startup fails when the pepper, upstream key, database, or bind policy is invalid. An empty device
allowlist is valid during initial provisioning. Public binding additionally requires
`RELAY_ALLOW_PUBLIC_BIND=true`; production should not use it.

## Device-key administration

Set `RELAY_AUTO_DEVICE_LIMIT=unlimited` to admit verified phones without a total
installation cap. This can increase aggregate model costs. A positive integer caps
the total number of self-service keys. Zero (the default) disables new admissions.
Daily request limits, rate limits, proof checks and blocking apply in every mode. A key identifies an installation.
Automatic issuance and renewal require server-verified hardware proof even when the request omits
its setup flag. Hardware proof identifies a supported installation, and does not prove a phone is unique. Blocked entries still occupy their slot so unblocking never exceeds the cap.
The limit applies to first admission. Lowering it does not revoke currently issued credentials.

Mobile clients send `auto_configure: true` with the ordinary device-key request.
Unverified challenges are temporary and expire after five minutes. Only after a valid
signature and phone proof does the relay create an entry and issue a credential in the same transaction.
The daily limit comes from `RELAY_REQUESTS_PER_DAY` on first setup. Renewal keeps the
key ID, limits, usage and device block status. A missing flag retains the existing policy.

On Linux run the shared Android verifier locally with an authenticated, protected Unix
socket directory. The socket must be writable by the service group, and its directory
must be writable only by the verifier. The verifier checks the installed release signer,
package, minimum version, boot state, hardware trust and a fresh, purpose-bound signature.
The optional `android_nonce` in the response is the hex SHA-256 of the signed challenge.
The client supplies `android_proof` with base64 `chain` and `signature` at verification.
Missing, stale, replayed or invalid proofs and verifier outages cannot create credentials.
Verified credentials expire after 24 hours. Refresh uses another signed enrollment and
preserves daily usage. A valid bearer token still needs protection until expiry or revocation.

Set `RELAY_REQUIRE_ANDROID_PROOF=true` for a phone-only service. This also requires proof
for manually allowlisted clients and invalidates unverified device tokens, including desktop
clients. With the flag off, the existing manual allowlist remains separate. Public self-service
never inherits that exemption. Administrative keys remain independent in both modes.

Admins with `usage.admin.write` can send `{"blocked":true}` or `{"blocked":false}` to
`PUT /internal/admin/devices/:device_pubkey/block`. Blocking revokes the device's keys,
invalidates pending challenges and denies new reservations. It cannot recall an already
dispatched request. Unblocking permits a fresh signed enrollment and never revives old tokens.
This action does not affect heartbeat rewards or personally configured providers.

The admin CLI reads only `RELAY_KEY_PEPPER`, `RELAY_DATABASE_PATH`, and the default daily limit.
Enrollment must prove possession of the device private key. The CLI can only issue admin keys.

```bash
llm-relay-server device allow --label device-name --device-pubkey SLOT0_PUBKEY --daily-limit 100
llm-relay-server device list
llm-relay-server device revoke SLOT0_PUBKEY
llm-relay-server key issue-admin --label website-admin
llm-relay-server key list
llm-relay-server key revoke KEY_ID
```

`issue-admin` creates a separate service credential with read/write usage-administration scopes.
It cannot call models or chat completions and is excluded from device counts and usage pages. Keep
it only in the website backend environment. The loopback-only administration API provides paged
allowlist and enrollment state at `GET /internal/admin/device-allowlist`, paged device usage at
`GET /internal/admin/usage`, and updates an active limit at
`PUT /internal/admin/devices/:device_pubkey/daily-limit`; every limit change is written to the immutable
`relay_admin_audit` table.

On first use, an allowlisted installation calls `POST /v1/device-key/request`, signs the returned
canonical challenge with Slot 0, and submits it to `POST /v1/device-key/verify`. The raw relay key
is returned once and stored in the installation's private credential broker. Normal model calls use
that bearer key and do not sign every request. A 401 response permits one automatic re-enrollment;
revoked devices cannot obtain a replacement.

## API

```bash
curl https://llm.example.test/health

curl https://llm.example.test/v1/models \
  -H 'Authorization: Bearer DEVICE_KEY'

curl https://llm.example.test/v1/quota \
  -H 'Authorization: Bearer DEVICE_KEY'

curl https://llm.example.test/v1/chat/completions \
  -H 'Authorization: Bearer DEVICE_KEY' \
  -H 'Content-Type: application/json' \
  -d '{"model":"minimax","messages":[{"role":"user","content":"Hello"}]}'

curl https://llm.example.test/v1/capabilities \
  -H 'Authorization: Bearer DEVICE_KEY'
```

Both JSON and SSE (`stream=true`) Chat Completions responses are supported. Public model aliases
are replaced with the server-owned upstream model before dispatch and restored in responses.
The relay also exposes an exact allowlist of native provider endpoints used by the bundled image,
speech, video, and music skills. It never accepts a caller-provided upstream URL and never forwards
the caller's authorization header. The request body limit defaults to 50 MiB and may be configured
up to 128 MiB; keep the nginx `client_max_body_size` no lower than the application value.
`/health/live`, `/health/ready`, and `/internal/admin/*` are loopback-only endpoints and must not be
published by the reverse proxy.

## Verification

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Deployment templates are under `deploy/`. Install `nginx-llm-relay-logging.conf` in nginx's `http`
context before enabling `nginx-llm-relay.conf`. The service unit uses a dedicated unprivileged account,
a private environment file, and a dedicated `/var/lib/llm-relay` data directory. Build the release
binary on a compatible build host; do not install a Rust toolchain on a small production server.
