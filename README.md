# BYTE CITY — Night Watch Engine

> **RUET CSE Fest 2K27 | BYTE CITY AI Hackathon (Mission 01 — Online Preliminary)**  
> A high-performance, deterministic, concurrency-safe real-time banking fraud detection and transaction decision engine built with **Axum**, **Tokio**, and **SQLite (`rusqlite`)**.

---

## Table of Contents

1. [Overview](#overview)
2. [System Architecture](#system-architecture)
3. [Component Breakdown](#component-breakdown)
4. [7-Step Decision Pipeline](#7-step-decision-pipeline)
5. [API Documentation](#api-documentation)
6. [Project Structure](#project-structure)
7. [Environment Variables](#environment-variables)
8. [Local Development & Testing](#local-development--testing)
9. [Deployment Guidelines](#deployment-guidelines)

---

## Overview

**Night Watch** processes concurrent streams of simulated banking events across isolated `session_id`s ("nights") and returns synchronous decisions (`APPROVE`, `HOLD`, `DECLINE`, `ACK`) over HTTP within strict latency limits (`<= 8s` per request).

### Core Capabilities
- **Deterministic English-to-Rule Compiler**: Translates natural-English fraud rules (*Rule Language §1.7* & *§2 Keyword Table*) into executable condition ASTs in sub-millisecond time—no external LLM calls or runtime API latency. Includes resilient per-rule fallback so one unreadable rule never invalidates an entire ruleset.
- **Complete Fact & Feature Engine**: Computes all **8 built-in facts** and **49 sliding-window / history feature keywords** over `seq`-ordered session history, including events processed prior to `RULES_UPDATE`.
- **7-Step Banking Ledger & Analyst Verdicts**: Handles money-in (`SALARY_CREDIT`, `REMITTANCE_IN`), money-out (`TRANSFER`, `MFS_CASHOUT`, `CARD_TXN`, `BILL_PAY`), `INTERNAL` rail transfers, Dhaka-clock (`+06:00`) hourly `hold_capacity_per_hour`, irreversible `FREEZE` actions, and `ANALYST_VERDICT` (`FRAUD` / `LEGIT` + `confirmed_fraud`).
- **Out-of-Order & Messy Delivery Resilience**: Buffers out-of-order events per session using `config.gap_timeout_ms`, drains contiguous sequences immediately upon missing-event arrival, skips timed-out gaps cleanly (`409 STALE_SEQ`), and replays idempotent responses (`409 PAYLOAD_MISMATCH` on conflicting payloads, tolerating `received_at` differences on redelivery).
- **Multi-Core Concurrency & Batched SQLite WAL Persistence**: Isolates each `session_id` behind its own `Mutex<State>` on Tokio worker threads, while a background flusher writes dirty snapshots in batched SQLite transactions (`FLUSH_INTERVAL_MS`, default `50 ms`) and flushes cleanly on `SIGINT`/`SIGTERM`.
- **Automatic Session Lifecycle Cleanup**: Periodically sweeps ended (`SESSION_ENDED_TTL_MIN`) and idle (`SESSION_IDLE_TTL_MIN`) sessions to keep memory and disk usage bounded across 48-hour evaluation windows.

---

## System Architecture

```text
                         +-------------------------------+
                         |     Client / Grader Stream    |
                         |  (Concurrent Nights, Bursts)  |
                         +---------------+---------------+
                                         |
                               HTTP (GET /health, POST /decide)
                                         |
                                         v
+---------------------------------------------------------------------------------+
| 1. HTTP Layer (src/app.rs - Axum 0.7)                                           |
|    - GET /health  --> 200 {"status":"ok"}                                       |
|    - POST /decide --> Parse raw body as JSON (5 MB limit) -> 400 MALFORMED_JSON |
+----------------------------------------+----------------------------------------+
                                         |
                                         v
+---------------------------------------------------------------------------------+
| 2. Request Schema Validator (src/validator.rs)                                  |
|    - Validates envelope, 15 event types, enums, positive ints, +06:00 timestamps|
|    - 400 errors (MISSING_FIELD, INVALID_FIELD, UNKNOWN_TYPE) return immediately |
|      without mutating session state or consuming a seq turn                     |
+----------------------------------------+----------------------------------------+
                                         |
                                         v
+---------------------------------------------------------------------------------+
| 3. Session Manager & Per-Night Coordinator (src/session/manager.rs)             |
|    - Looks up session_id (400 UNKNOWN_SESSION if absent; SESSION_START creates) |
|    - Acquires per-session Mutex<State> (isolated across sessions)               |
|    - Checks account membership (400 UNKNOWN_ACCOUNT)                            |
|    - Idempotency check (ignoring received_at):                                  |
|        * Stored seq + same payload  --> Replay stored response                  |
|        * Stored seq + diff payload  --> 409 PAYLOAD_MISMATCH                    |
|    - Sequence ordering:                                                         |
|        * seq < next_seq             --> 409 STALE_SEQ                           |
|        * seq == next_seq            --> Execute, advance next_seq, drain buffer |
|        * seq > next_seq             --> Buffer in BTreeMap & arm gap_timeout_ms |
+----------------------------------------+----------------------------------------+
                                         |
                                         v
+---------------------------------------------------------------------------------+
| 4. Event Processor & Rule Engine (src/compiler/, src/engine/)                   |
|    - SESSION_START / RULES_UPDATE --> Deterministic English-to-AST Compiler     |
|    - Non-money / ANALYST_VERDICT  --> Update history / holds / confirmed_fraud  |
|    - Money events                 --> 7-Step Decision Pipeline                  |
+----------------------------------------+----------------------------------------+
                                         |
                                         v
+---------------------------------------------------------------------------------+
| 5. Persistence & Lifecycle Background Tasks (src/session/store.rs, src/app.rs)  |
|    - Marks session_id dirty in memory                                           |
|    - Background flusher commits dirty snapshots in batched SQLite WAL txns      |
|    - Periodic cleanup sweep removes expired ended/idle sessions                 |
|    - Graceful SIGINT/SIGTERM flushes all dirty sessions before exit             |
+---------------------------------------------------------------------------------+
```

---

## Component Breakdown

### 1. HTTP & Validation Layer (`src/app.rs`, `src/validator.rs`)
- Parses raw request bytes as JSON regardless of `Content-Type` header (`400 MALFORMED_JSON` on invalid JSON or non-object payloads).
- Enforces strict schema validation across all **15 event types** (`MISSING_FIELD` for absent/`null` required fields, `INVALID_FIELD` for type/enum/range/timestamp violations, `UNKNOWN_TYPE` for unrecognized event types).
- All `400` validation errors are stateless: they never mutate balances, never store responses, and never consume a `seq` slot.

### 2. Per-Session Coordinator & Out-of-Order Engine (`src/session/manager.rs`, `src/canonical.rs`)
- **Session Isolation**: `Manager` maps `session_id -> Arc<Coordinator>`. Each `Coordinator` owns its own `Mutex<State>`, allowing different nights to execute in parallel across all CPU cores.
- **Canonical Payload Comparison**: `canonical.rs` serializes JSON with sorted keys and strips `received_at` when hashing/comparing payloads for duplicate detection—ensuring redeliveries with updated `received_at` replay identically while real payload changes return `409 PAYLOAD_MISMATCH`.
- **Gap Buffering & Timer**: When `seq > next_seq`, the request suspends on a Tokio `oneshot` channel while buffered in a `BTreeMap<i64, Pending>`. Missing slots `next_seq..seq` receive a deadline of `now + config.gap_timeout_ms`. When a gap times out, `next_seq` advances past the missing `seq` (which becomes `409 STALE_SEQ` if it arrives later) and contiguous buffered events drain immediately in `seq` order.

### 3. Deterministic Rule Compiler (`src/compiler/parser.rs`, `src/compiler/keywords.rs`)
- Compiles natural-English rule texts following *Rule Language §1.7* into an AST (`All`, `Any`, `Not`, `Leaf { fact, op, value }`) without external API calls.
- Supports strict JSON types (`"the number 1"` vs `true`), Unicode NFC `contains_any` string matching, Bangla/Unicode quoted literals, empty lists/groups, `is_missing`, `in`/`not_in`, `eq`/`neq`, and numeric comparisons (`gt`, `gte`, `lt`, `lte`) using 64-bit integers (`i64`).
- Sorts rules by ascending `priority`, breaking ties by ascending `id` code-point order.
- Unknown facts or unconfigured time windows map to missing facts (`null`) rather than failing compilation.

### 4. Fact & Feature Engine (`src/engine/features.rs`, `src/engine/evaluator.rs`, `src/engine/ruleset.rs`)
- Computes only the built-in facts and `f.*` features referenced by **enabled** rules in the active ruleset.
- Scans `seq`-ordered session history (including events from before the latest `RULES_UPDATE`) over exact inclusive `[t - W, t]` minute windows and Dhaka (`+06:00`) calendar days.
- Combines matched rules using severity precedence (`DECLINE > HOLD > APPROVE`), collects `reason_codes` in evaluation order exclusively from matched rules whose decision matches the winning decision, and sets `freeze_candidate` when a winning `DECLINE` rule specifies `freeze`.

### 5. Batched SQLite WAL Persistence & Cleanup (`src/session/store.rs`, `src/session/snapshot.rs`)
- Opens SQLite with `PRAGMA journal_mode = WAL`, `PRAGMA synchronous = NORMAL`, and `PRAGMA busy_timeout = 5000`.
- Instead of blocking every HTTP request on a synchronous disk write, `Coordinator` marks the `session_id` dirty; a background task flushes all dirty snapshots in a single SQLite transaction every `FLUSH_INTERVAL_MS` (default `50 ms`).
- On `SIGINT`/`SIGTERM`, the server stops accepting new requests, drains in-flight work, and flushes all remaining dirty sessions before exiting.
- On startup, `Store::load_all()` restores persisted sessions and re-arms coordinators automatically.

---

## 7-Step Decision Pipeline

Every valid, non-duplicate money event goes through `src/engine/ledger.rs` in strict order:

1. **Money Coming In (`SALARY_CREDIT`, `REMITTANCE_IN`)**: Immediately credits `available_balance` (even if frozen) and returns `APPROVE` with `["NONE"]`.
2. **Frozen Account Check**: If `account_id` is frozen, declines immediately with `["ACCOUNT_FROZEN"]`.
3. **Funds Check**: If `available_balance < amount`, declines immediately with `["INSUFFICIENT_FUNDS"]`.
4. **Rule Engine**: Evaluates the live compiled ruleset against computed facts and features.
5. **Hold Capacity**: If decision is `HOLD` and `holds_by_hour[dhaka_hour] >= hold_capacity_per_hour`, overrides decision to `APPROVE` and `reason_codes` to `["HOLD_CAPACITY_EXCEEDED"]` (preserving `matched_rules`). Capacity is never refunded on resolution.
6. **Freeze Action**: If final decision is `DECLINE` and any matched `DECLINE` rule has `freeze: true`, emits `{"type":"FREEZE","account_id":...}` in `actions` and permanently freezes the account for the night.
7. **Apply & Store**:
   - `APPROVE`: Debits sender `available_balance`; if `TRANSFER` with `rail == "INTERNAL"`, immediately credits receiver `available_balance`.
   - `HOLD`: Moves `amount` from `available_balance` to `reserved`, increments the Dhaka hour hold counter, and records an `OPEN` hold.
   - `DECLINE`: Leaves balances unchanged.
   - Appends event to `history`, sets `balance_after`, and stores the response under `seq`.

**Analyst Verdicts (`ANALYST_VERDICT`)**:
- If `verdict == "FRAUD"` on a `TRANSFER`, permanently marks `counterparty.account_id` in `confirmed_fraud_payees` (`counterparty.confirmed_fraud = true` for future transfers).
- If `ref_seq` points to an `OPEN` hold: `FRAUD` releases `reserved` back to `available_balance`; `LEGIT` captures `reserved` and credits the receiver on `INTERNAL` transfers.

---

## API Documentation

Full endpoint specifications, request/response schemas, all 15 event types, and all 9 error codes are documented in **[docs/API.md](docs/API.md)**.

---

## Project Structure

```text
bytecity-night-watch-rs/
├── docs/
│   └── API.md                  # Full HTTP API & Schema Reference
├── src/
│   ├── main.rs                 # Server bootstrap, Tokio runtime & graceful shutdown
│   ├── lib.rs                  # Library exports
│   ├── app.rs                  # Axum router (GET /health, POST /decide) & background tasks
│   ├── types.rs                # Event, response, rule AST, and domain models
│   ├── validator.rs            # Schema, enum, positive-int & +06:00 timestamp validation
│   ├── canonical.rs            # Canonical JSON serializer for PAYLOAD_MISMATCH detection
│   ├── time.rs                 # Dhaka (+06:00) calendar days, hour keys & minute math
│   ├── rx.rs                   # Regex helpers (fancy-regex)
│   ├── compiler/
│   │   ├── keywords.rs         # Official keyword registry (8 built-in facts, 49 features)
│   │   └── parser.rs           # Deterministic Section 1.7 English-to-AST compiler
│   ├── engine/
│   │   ├── features.rs         # All 8 built-in facts & 49 sliding-window features
│   │   ├── evaluator.rs        # Strict-type & Unicode NFC condition AST evaluator
│   │   ├── ruleset.rs          # Priority/code-point sorting & winning-decision reasons
│   │   └── ledger.rs           # 7-step banking pipeline, holds, freeze & analyst verdicts
│   └── session/
│       ├── manager.rs          # Per-session lock, OOO sequencer, gap timer & cleanup
│       ├── snapshot.rs         # Serializable session state snapshot
│       └── store.rs            # Batched SQLite WAL persistence (rusqlite)
├── tests/
│   ├── night0.rs               # Official Night 0 replay (with OOO wave) & error/cleanup tests
│   ├── clarifications.rs       # Winning-decision reasons & received_at redelivery tests
│   ├── compiler.rs             # 118-rule compiler golden corpus verification
│   └── fixtures/               # Night_Watch_Night_0.json & compiler_golden.json
├── Cargo.toml
├── Cargo.lock
└── Dockerfile
```

---

## Environment Variables

| Variable | Default | Description |
|---|---|---|
| `PORT` | `3000` | HTTP listen port |
| `HOST` | `0.0.0.0` | Network interface bind address |
| `DB_PATH` | `data/night-watch.db` | SQLite database file path (`:memory:` for in-memory mode) |
| `FLUSH_INTERVAL_MS` | `50` | Interval (ms) for batched SQLite snapshot flushes |
| `SESSION_ENDED_TTL_MIN` | `30` | Minutes to retain a session after `SESSION_END` for duplicate replay |
| `SESSION_IDLE_TTL_MIN` | `180` | Minutes to retain an idle session before cleanup |
| `SESSION_SWEEP_INTERVAL_MIN` | `5` | Background cleanup sweep interval in minutes (`0` disables) |

---

## Local Development & Testing

**Prerequisites:** Rust toolchain (`rustup` / `cargo`, edition 2021).

```bash
# Run all unit, compiler golden, Night 0, and clarification tests
cargo test

# Build optimized release binary (LTO + opt-level 3)
cargo build --release

# Run server locally
PORT=3000 DB_PATH=data/night-watch.db ./target/release/night-watch
```

Verify health locally:
```bash
curl -s http://127.0.0.1:3000/health
# {"status":"ok"}
```

---

## Deployment Guidelines

### 1. Containerized Deployment (Docker)
The included multi-stage [`Dockerfile`](Dockerfile) builds a static-linked release binary on `rust:1-slim` and runs it on a minimal `debian:bookworm-slim` image with `/app/data` configured as a persistent volume.

```bash
docker build -t night-watch .
docker run -d \
  --name night-watch \
  --restart unless-stopped \
  -p 3000:3000 \
  -v night_watch_data:/app/data \
  -e PORT=3000 \
  -e HOST=0.0.0.0 \
  -e DB_PATH=/app/data/night-watch.db \
  -e FLUSH_INTERVAL_MS=50 \
  night-watch
```

### 2. Cloud PaaS (Render / Railway / Fly.io)
1. Connect this GitHub repository and select **Docker** as the runtime (uses `Dockerfile` automatically).
2. Attach a **Persistent Disk / Volume** mounted at `/app/data` so SQLite WAL state survives restarts.
3. Set environment variables:
   - `HOST=0.0.0.0`
   - `DB_PATH=/app/data/night-watch.db`
   - `FLUSH_INTERVAL_MS=50`
   - `PORT` (provided automatically by the platform, or `3000`).
4. Configure the platform health check path to `/health` (returns `200 {"status":"ok"}`).
5. Ensure the service is on an always-on instance (no sleep/scale-to-zero during the 48-hour evaluation window).

### 3. VPS + HTTPS Reverse Proxy (Caddy / Nginx)
If deploying on a Linux VPS, expose the container over HTTPS using **Caddy** (automatic Let's Encrypt TLS):

```caddyfile
your-domain.example.com {
    reverse_proxy 127.0.0.1:3000
}
```

Or **Nginx** with Certbot:
```nginx
server {
    listen 443 ssl http2;
    server_name your-domain.example.com;

    client_max_body_size 5m;

    location / {
        proxy_pass http://127.0.0.1:3000;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_read_timeout 15s;
    }
}
```

### 4. Production Readiness Checklist
- [ ] `GET https://<your-domain>/health` returns HTTP `200` with `{"status":"ok"}` within 90s.
- [ ] Persistent storage is mounted at `/app/data` (`DB_PATH=/app/data/night-watch.db`).
- [ ] `POST https://<your-domain>/decide` accepts JSON payloads and returns expected `200`/`400`/`409` responses under 8s.
- [ ] Container restart policy is set (`--restart unless-stopped`) and service remains up for the full 48-hour evaluation window.
