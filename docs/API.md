# Night Watch — API Documentation

This document specifies the HTTP API contract, request/response schemas, all 15 event types, and error handling implemented by the Night Watch service.

---

## Base Endpoints

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/health` | Service readiness check |
| `POST` | `/decide` | Process a single banking/control event synchronously |

- Maximum request body size: **5 MB**
- Every `POST /decide` body is parsed as JSON regardless of the `Content-Type` header.
- Timestamps must use whole-second Bangladesh time format: `YYYY-MM-DDTHH:MM:SS+06:00`.

---

## 1. `GET /health`

Returns HTTP `200` when the server is ready to accept traffic.

### Response (`200 OK`)
```json
{
  "status": "ok"
}
```

---

## 2. `POST /decide`

Processes one event for a `session_id` and returns the synchronous decision or error.

### 2.1 Common Request Envelope

Every valid request is a JSON object containing these required fields:

| Field | Type | Description |
|---|---|---|
| `session_id` | `string` | Unique identifier for one simulated night (fully isolated) |
| `seq` | `integer` (`>= 1`) | Event sequence number (`1..N`). `SESSION_START` must have `seq = 1`. |
| `type` | `string` | One of the 15 official event types below |
| `ts` | `timestamp` | Event timestamp (`YYYY-MM-DDTHH:MM:SS+06:00`), strictly increasing with `seq` |
| `received_at` | `timestamp` | Bank server receipt timestamp (`YYYY-MM-DDTHH:MM:SS+06:00`). Ignored in duplicate detection. |

---

### 2.2 Event Types & Required Fields

#### Control & Ruleset Events

1. **`SESSION_START`** (`seq` must be `1`)
   - `config`:
     - `night_start` (`timestamp`), `night_end` (`timestamp`)
     - `hold_capacity_per_hour` (`integer >= 0`)
     - `gap_timeout_ms` (`integer >= 1`)
     - `accounts`: array of `{ account_id: string, customer_id: string, balance: integer >= 0 }`
     - `rules`: `{ version: string, default: { decision: "APPROVE"|"HOLD"|"DECLINE", reason: string }, rules: [{ id, priority, enabled, text }] }`

2. **`RULES_UPDATE`**
   - `rules`: complete replacement ruleset object (same structure as `config.rules`).

3. **`SESSION_END`**
   - No additional fields beyond the envelope. Marks the session ended (retained for `SESSION_ENDED_TTL_MIN` for duplicate replay).

#### Non-Money Customer & Analyst Events

All customer events below require the `customer` object:
`{ id, segment, age_band, account_age_days, last_active_days, avg_monthly_out, home_geo }`
- `segment`: `STUDENT` | `SALARIED` | `BUSINESS` | `ELDERLY` | `EXPAT_FAMILY` | `GENERAL`
- `age_band`: `18-25` | `26-35` | `36-45` | `46-59` | `60+`

4. **`LOGIN`**
   - `customer`, `device_id` (`string`), `geo` (`string`), `success` (`boolean`)

5. **`DEVICE_CHANGE`**
   - `customer`, `old_device_id` (`string`), `new_device_id` (`string`)

6. **`SIM_SWAP`**
   - `customer`

7. **`PASSWORD_RESET`**
   - `customer`, `device_id` (`string`), `method` (`string`, e.g. `"SMS_OTP"`, `"CALL_CENTER"`)

8. **`BENEFICIARY_ADD`**
   - `customer`, `beneficiary`: `{ account_id: string, bank: string, name: string }`

9. **`ANALYST_VERDICT`** (does not carry `customer`)
   - `ref_seq` (`integer >= 1`): `seq` of the earlier event in the same night
   - `verdict`: `"FRAUD"` | `"LEGIT"`

#### Money-In Events

10. **`SALARY_CREDIT`**
    - `customer`, `account_id` (`string`), `amount` (`integer >= 1`), `source` (`string`)

11. **`REMITTANCE_IN`**
    - `customer`, `account_id` (`string`), `amount` (`integer >= 1`), `source_country` (`string`)

#### Money-Out Events

12. **`TRANSFER`**
    - `customer`, `account_id` (`string`), `amount` (`integer >= 1`)
    - `rail`: `"NPSB"` | `"BEFTN"` | `"RTGS"` | `"INTERNAL"`
    - `device_id` (`string`), `geo` (`string`)
    - `counterparty`: `{ account_id: string, bank: string, name: string, first_seen: "YYYY-MM-DD" | null }`
    - `memo` (`string | null`, optional)

13. **`MFS_CASHOUT`**
    - `customer`, `account_id` (`string`), `amount` (`integer >= 1`), `agent_id` (`string`), `geo` (`string`)
    - `memo` (`string | null`, optional)

14. **`CARD_TXN`**
    - `customer`, `account_id` (`string`), `amount` (`integer >= 1`), `card_id` (`string`)
    - `merchant`: `{ id: string, category: string, country: string }`
    - `entry_mode`: `"ONLINE"` | `"POS"`

15. **`BILL_PAY`**
    - `customer`, `account_id` (`string`), `amount` (`integer >= 1`), `biller_category` (`string`)

---

## 3. Success Responses (`200 OK`)

### 3.1 Non-Money Events
Returned for `SESSION_START`, `SESSION_END`, `RULES_UPDATE`, `LOGIN`, `DEVICE_CHANGE`, `SIM_SWAP`, `PASSWORD_RESET`, `BENEFICIARY_ADD`, and `ANALYST_VERDICT`:

```json
{
  "decision": "ACK",
  "reason_codes": ["NONE"],
  "matched_rules": [],
  "actions": []
}
```

### 3.2 Money Events
Returned for `SALARY_CREDIT`, `REMITTANCE_IN`, `TRANSFER`, `MFS_CASHOUT`, `CARD_TXN`, and `BILL_PAY`:

```json
{
  "decision": "DECLINE",
  "reason_codes": ["ACCOUNT_TAKEOVER"],
  "matched_rules": ["R-ATO-02"],
  "actions": [
    {
      "type": "FREEZE",
      "account_id": "A-113"
    }
  ],
  "balance_after": 50000,
  "facts": {
    "f.mins_since_sim_swap": 20,
    "counterparty.is_new": true,
    "f.out_count_10m": 0
  },
  "explanation": "DECLINE TRANSFER of 15000 Taka; matched=[R-ATO-02]; reason=[ACCOUNT_TAKEOVER]; balance_after=50000."
}
```

| Field | Type | Notes |
|---|---|---|
| `decision` | `string` | `APPROVE` \| `HOLD` \| `DECLINE` |
| `reason_codes` | `string[]` | Fraud family codes from winning-decision matched rules, system pipeline code (`ACCOUNT_FROZEN`, `INSUFFICIENT_FUNDS`, `HOLD_CAPACITY_EXCEEDED`), or `["NONE"]` |
| `matched_rules` | `string[]` | Rule IDs in evaluation order (`[]` if none or skipped before rule engine) |
| `actions` | `object[]` | `[]` or `[{"type":"FREEZE","account_id":"..."}]` |
| `balance_after` | `integer` | Available balance of `account_id` after this event |
| `facts` | `object` | Computed built-in facts and `f.*` features read by enabled rules (omitted if event did not reach the rule engine) |
| `explanation` | `string` | Human-readable summary of the decision |

---

## 4. Error Responses (`400`, `409`, `422`)

All errors return `{ "error": "<CODE>" }` with the corresponding HTTP status:

| HTTP Status | `error` Code | Trigger Condition | Mutates State / Consumes `seq`? |
|---|---|---|---|
| `400` | `MALFORMED_JSON` | Body is empty, invalid JSON, or not a JSON object | No |
| `400` | `MISSING_FIELD` | A required field is absent or `null` | No |
| `400` | `INVALID_FIELD` | Wrong type, non-positive `amount`, invalid enum, malformed `+06:00` timestamp, etc. | No |
| `400` | `UNKNOWN_TYPE` | `type` is not one of the 15 supported event types | No |
| `400` | `UNKNOWN_SESSION` | `session_id` has not had a `SESSION_START` (or was evicted after TTL) | No |
| `400` | `UNKNOWN_ACCOUNT` | Money event's `account_id` or `INTERNAL` transfer's `counterparty.account_id` is not in `config.accounts` | No |
| `409` | `PAYLOAD_MISMATCH` | Same `session_id` + `seq` arrives with a different payload (ignoring `received_at`) | No |
| `409` | `STALE_SEQ` | Event arrives after `next_seq` has already skipped past its `seq` via `gap_timeout_ms` | No |
| `422` | `COMPILATION_FAILED` | Ruleset could not be compiled on `SESSION_START` or `RULES_UPDATE` | Yes (consumes `seq`) |

---

## 5. Ordering, Idempotency & Concurrency Semantics

- **Out-of-Order Buffering**: Events arriving with `seq > next_seq` are held in-memory up to `config.gap_timeout_ms`. When missing `seq`s arrive in time, all contiguous events execute in strict `seq` order and return their `200` responses.
- **Gap Timeout**: If a missing `seq` does not arrive within `config.gap_timeout_ms`, it is skipped; buffered higher `seq`s drain immediately, and any late arrival for the skipped `seq` receives `409 STALE_SEQ`.
- **Duplicate Redelivery**: Re-sending an already-processed `(session_id, seq)` with the same payload (even with a different `received_at`, and even after `RULES_UPDATE`) replays the exact original HTTP status and JSON body.
- **Per-Session Serialization**: Concurrent bursts targeting the same `session_id` are serialized safely per session, while different `session_id`s execute concurrently across worker threads.
