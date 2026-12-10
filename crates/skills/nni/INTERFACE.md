# nni Interface Spec

## Capability Summary

`nni` exposes structured, policy-gated access to the local NNI runtime. It reports device signer
status, controls the heartbeat intent, reads public network statistics, reads private rewards and
public Bancor data, estimates reward APR from settled evidence, and previews Bancor quotes. It
never enables simulated signing, changes remote nodes, returns full keys/signatures, or executes a
Bancor trade. Final user-facing prose is synthesized by the agent in the user's language.

The process is a thin adapter over the authenticated local NNI gateway. It must not read NNI state
files, invoke hardware helpers, or call a remote NNI node directly.

Treat signer facts independently: `simulation_enabled=true` means an explicitly enabled simulated
signer is active even though `hardware_chip_present=false`; `simulation_enable_available=true`
means simulation could be enabled elsewhere but is not active. Local participation eligibility does
not imply remote network authorization.

Action selection semantics:

- `status` is the self-contained local device-and-heartbeat summary. Use it alone when a request
  asks for signer source, local participation eligibility, network authorization, and heartbeat
  enablement together. It does not query remote network statistics.
- `bancor_account` is the only action for the current signer's AIC/USD balances and that
  signer's own recent trades. Its `limit` bounds the account-owned trade rows. It performs its own
  signer and remote-authorization checks, so call it alone and do not preflight with
  `device_status` or combine it with `bancor_market_trades` for an account or "my trades" request.
- `bancor_market_trades` returns public market-wide trades and must not be presented as the current
  device's own trades.
- `network_stats` reads the selected node's public aggregate contract. It does not require a local
  signer and does not expose device-level reward history. Use `my_rewards` for the current signer's
  private reward totals and records.
- For a general status summary, report the latest dated reward from `my_rewards.records[].reward_aic`
  and leave out counts, distributions, and uniformity claims. When the user asks about the history
  or distribution, use only the observed range or groups with verified counts. A row preview cannot
  establish totals or uniform rewards across the full history, even when its visible values match.
  Keep network totals, reward policy weights, and a signer's observed grants separate.
- A successful `bancor_account` or `bancor_market` result remains available during synthesis and
  reply repair. Include supported fields within the request's scope and omit optional fields
  silently. Report a requested value as unavailable only when its owning result supports that.
- `reward_apr` is the self-contained action for APR or annualized reward questions. It requires the
  device's USD price, reads signed reward history and current Bancor market data concurrently from
  the selected node, and returns live plus week/month/year estimates. Do not call `my_rewards` and
  `bancor_market` separately for the same APR request.
- Signatures used by `my_rewards`, `reward_apr`, and `bancor_account` authenticate private reads
  only. These observe actions do not claim rewards, submit a trade, transfer assets, or mutate the
  remote account. If signing is unavailable, describe the private-read authentication blocker and
  do not imply that a reward claim or transaction was attempted.
- `bancor_market` answers public pool status, reserve, current marginal-price, fee-rate, and current
  UTC-day price questions. `bancor_candles` answers historical OHLCV questions, while
  `bancor_market_trades` answers recent public market-trade questions.
- Machine timestamps ending in `_ts` or `_unix` have a deterministic companion `_utc` field. Use
  the supplied `_utc` value when presenting a date; do not independently calculate a calendar date
  from the numeric timestamp. If no companion exists, preserve the numeric timestamp.
- A `null` observed field means only that the value was unavailable or not observed in this
  response. Do not infer a storage policy, history-retention rule, implementation detail, or causal
  explanation from `null`; report the field as unavailable when it matters to the request.

## Actions

| Action | Effect | Required parameters | Optional parameters | Signer required |
| --- | --- | --- | --- | --- |
| `status` | observe | - | - | no |
| `device_status` | observe | - | - | no |
| `heartbeat_status` | observe | - | - | no |
| `heartbeat_enable` | mutate | - | - | yes |
| `heartbeat_disable` | mutate | - | - | no |
| `heartbeat_now` | mutate | - | - | yes |
| `network_stats` | observe | - | - | no |
| `my_rewards` | observe | - | `limit` | yes |
| `reward_apr` | observe | `device_price_usd` | - | yes |
| `bancor_market` | observe | - | - | no |
| `bancor_account` | observe | - | `limit` | yes |
| `bancor_market_trades` | observe | - | `limit` | no |
| `bancor_candles` | observe | - | `interval`, `limit`, `end_time_ts` | no |
| `bancor_quote` | observe | `side`, `pay_amount` | `pay_asset`, `slippage_bps` | no |

`interval` is one of `1m`, `5m`, `15m`, `1h`, `4h`, `1d`, `1w`, `1y`.
`side` is `buy` or `sell`. `pay_amount` is a positive decimal string. `slippage_bps` is bounded by
the Bancor domain validator. Public lists are bounded; market trades return at most 100 rows and
candles at most 300 rows.

## Parameter Contract

| Action | Param | Required | Type | Default | Description |
| --- | --- | --- | --- | --- | --- |
| all | `action` | yes | enum | - | One of the actions listed above; free-text intent is rejected. |
| `my_rewards`, `bancor_account`, `bancor_market_trades` | `limit` | no | integer | action-specific | Between 1 and 100. |
| `reward_apr` | `device_price_usd` | yes | decimal string | - | Positive device cost in USD, with at most 8 decimal places. |
| `bancor_candles` | `interval` | no | enum | `5m` | One of `1m`, `5m`, `15m`, `1h`, `4h`, `1d`, `1w`, `1y`. |
| `bancor_candles` | `limit` | no | integer | `120` | Between 1 and 300. |
| `bancor_candles` | `end_time_ts` | no | integer | current | Non-negative Unix timestamp. |
| `bancor_quote` | `side` | yes | enum | - | `buy` or `sell`. |
| `bancor_quote` | `pay_amount` | yes | decimal string | - | Positive amount; never pass a JSON float. |
| `bancor_quote` | `pay_asset` | no | enum | derived | `USD` for buy and `AIC` for sell. |
| `bancor_quote` | `slippage_bps` | no | integer | domain default | Between 0 and 10000 basis points. |

## Device State Semantics

- `signer_kind` is exactly `hardware`, `simulated`, or `unavailable`.
- `simulation_enabled=true` means the user explicitly enabled the simulated signer and it is the
  active signing source. It is compatible with `signer_available=true` and
  `hardware_chip_present=false`.
- `simulation_enable_available=true` means simulation could be enabled through the separate
  explicit UI control; it does not mean simulation is currently active.
- `local_participation_eligible` describes local signing eligibility. It does not imply remote
  authorization; interpret `network_authorization` independently.

## Reward Semantics

- NNI participation in this contract means authenticated periodic heartbeat participation and the
  associated reward accounting. It is not proof-of-work mining, block production, or a consensus
  role. Do not infer any of those concepts from signer or heartbeat fields.
- Reward values are observations returned by the selected NNI node. The skill does not calculate,
  override, or cache the economic schedule.
- Eligibility and reward history are keyed by hardware device. One asset owner may authorize
  multiple devices; each eligible device receives its own reward grant and immutable ledger source
  entry even when all grants credit the same asset account. Do not describe those grants as one
  merged payment. The account balance is their aggregate projection.
- `active_device_count` is the number of distinct eligible devices in the latest settled reward
  window. It is not a live process count.
- `current_reward_pool_aic` is the total reward pool for one window before distribution, not a
  per-device reward. `distribution=equal_per_eligible_device` states how that window is divided.
  Use actual reward records for a device's credited amount; do not estimate when window evidence is
  absent.
- `first_heartbeat_unix` and `halving_epoch_unix` identify the observed schedule origin.
  `halving_era`, `next_halving_at_unix`, and `rewards_ended` are authoritative node fields. Do not
  hardcode interval, initial pool, halving period, or end thresholds in an answer.
- `phase=scheduled` means rewards have not started, `phase=active` means the configured schedule is
  active, and `phase=disabled` means reward heartbeats are not accepted. Treat null schedule fields
  as unavailable rather than deriving replacements.

## APR Estimate Semantics

- `reward_apr` is an estimate, not a guaranteed return, market quote, or trading recommendation.
- `live` annualizes the latest settled device reward period. Each entry in `periods` annualizes the
  observed reward total over its actual available coverage, not an assumed full week, month, or
  year. `partial_coverage=true` identifies an incomplete named window.
- All calculations value AIC at the observed current pool marginal price. They exclude compounding,
  Bancor fees, and sell slippage. The response exposes these assumptions as machine fields.
- `calculation_status=insufficient_reward_history` means the node returned too little settled
  reward evidence for an estimate. Do not replace missing observations with configured reward-pool
  values or active-device-count projections.
- The skill requires one selected node and refuses to combine reward and market observations from
  different nodes. Decimal outputs remain strings; do not convert them to binary floats and then
  claim greater precision.

## Result Contract

Success returns `status=ok`, compact machine JSON in `text`, and the same envelope in `extra`:

```json
{"schema_version":1,"source_skill":"nni","status":"ok","action":"device_status","observed_at_ts":1,"data":{"signer_kind":"unavailable","signer_available":false}}
```

## Error Contract

Errors return `status=error`, a stable token in `error_text`, and canonical fields in `extra`:

```json
{"schema_version":1,"source_skill":"nni","status":"error","action":"heartbeat_enable","error_code":"nni_signature_device_unavailable","message_key":"skill.nni.nni_signature_device_unavailable","retryable":false,"details":{"signer_kind":"unavailable"}}
```

Runtime decisions must consume `extra.error_code`, `extra.retryable`, and structured details. They
must not parse `text` or `error_text` as natural language.

Important error codes include `nni_signature_device_unavailable`,
`nni_signature_helper_unavailable`, `nni_remote_node_unconfigured`,
`nni_device_not_authorized`, `nni_heartbeat_network_unavailable`,
`nni_network_stats_query_failed`, `nni_operation_in_progress`, `nni_argument_invalid`, and
`nni_response_contract_invalid`. APR-specific failures include `nni_apr_inputs_invalid` and
`nni_apr_snapshot_inconsistent`.

## Request/Response Examples

### Example 1: local status

```json
{"request_id":"nni-1","args":{"action":"status"},"user_id":1,"chat_id":2,"context":null}
```

```json
{"request_id":"nni-1","status":"ok","text":"{...}","error_text":null,"extra":{"schema_version":1,"source_skill":"nni","status":"ok","action":"status","observed_at_ts":1,"data":{"device":{"signer_kind":"unavailable","signer_available":false},"heartbeat":{"desired_enabled":false,"effective_state":"disabled"}}}}
```

### Example 2: candles

```json
{"request_id":"nni-2","args":{"action":"bancor_candles","interval":"15m","limit":100},"user_id":1,"chat_id":2,"context":null}
```

### Example 3: read-only quote

```json
{"request_id":"nni-3","args":{"action":"bancor_quote","side":"buy","pay_asset":"USD","pay_amount":"25","slippage_bps":50},"user_id":1,"chat_id":2,"context":null}
```

### Example 4: reward APR estimate

```json
{"request_id":"nni-4","args":{"action":"reward_apr","device_price_usd":"499.00"},"user_id":1,"chat_id":2,"context":null}
```
