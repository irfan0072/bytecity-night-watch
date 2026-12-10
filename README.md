# BYTE CITY — Night Watch Engine (Rust)

> **RUET CSE Fest 2K27 | BYTE CITY AI Hackathon (Mission 01 — Online Preliminary)**  
> A high-performance, deterministic, concurrency-safe real-time banking fraud detection and transaction decision engine built with **Rust**, **Axum 0.7**, **Tokio**, and **SQLite (`rusqlite`)**.

---

## Overview

**Night Watch** processes live streams of simulated banking events per isolated `session_id` and returns synchronous decisions (`APPROVE`, `HOLD`, `DECLINE`, `ACK`) over HTTP within strict latency limits.

### Key Capabilities
- **Deterministic English-to-Rule Compiler**: Translates natural-English fraud rules (*Rule Language §1.7* & *§2 Keyword Table*) into executable condition ASTs in sub-millisecond time—no external LLM calls or runtime API latency.
- **Complete Fact & Feature Engine**: Implements all **8 built-in facts** and **49 published feature keywords** over `seq`-ordered session history, including events processed prior to `RULES_UPDATE`.
- **7-Step Banking Ledger & Analyst Verdicts**: Handles money-in (`SALARY_CREDIT`, `REMITTANCE_IN`), money-out (`TRANSFER`, `MFS_CASHOUT`, `CARD_TXN`, `BILL_PAY`), `INTERNAL` rail transfers, Dhaka-clock (`+06:00`) hourly `hold_capacity_per_hour`, irreversible `FREEZE` actions, and `ANALYST_VERDICT` (`FRAUD` / `LEGIT` + `confirmed_fraud`).
- **Out-of-Order & Messy Delivery Resilience**: Buffers out-of-order events per session using `config.gap_timeout_ms`, drains contiguous sequences immediately upon missing-event arrival, skips timed-out gaps cleanly (`409 STALE_SEQ`), and replays idempotent responses (`409 PAYLOAD_MISMATCH` on conflicting payloads).
- **High-Throughput Batched SQLite Persistence**: Runs isolated sessions concurrently across Tokio worker threads with per-session locking, flushes dirty session snapshots in batched SQLite transactions (`FLUSH_INTERVAL_MS`), and persists state cleanly on `SIGINT`/`SIGTERM` shutdown.
- **Automatic Session Lifecycle Cleanup**: Supports configurable TTLs for ended and idle sessions to keep memory and storage bounded across long evaluation windows.

---

## API Contract

### `GET /health`
Returns service readiness with HTTP `200`:
```json
{"status":"ok"}
```

### `POST /decide`
Accepts any of the **15 official event types** (`SESSION_START`, `SESSION_END`, `RULES_UPDATE`, `LOGIN`, `DEVICE_CHANGE`, `SIM_SWAP`, `PASSWORD_RESET`, `BENEFICIARY_ADD`, `TRANSFER`, `MFS_CASHOUT`, `CARD_TXN`, `BILL_PAY`, `SALARY_CREDIT`, `REMITTANCE_IN`, `ANALYST_VERDICT`) and returns:
- **Money events (`200`)**: `{ decision, reason_codes, matched_rules, actions, balance_after, facts?, explanation }`
- **Non-money events (`200`)**: `{"decision":"ACK","reason_codes":["NONE"],"matched_rules":[],"actions":[]}`
- **Errors (`400` / `409` / `422`)**: `{"error":"<CODE>"}` (`MALFORMED_JSON`, `MISSING_FIELD`, `INVALID_FIELD`, `UNKNOWN_TYPE`, `UNKNOWN_SESSION`, `UNKNOWN_ACCOUNT`, `PAYLOAD_MISMATCH`, `STALE_SEQ`, `COMPILATION_FAILED`)

---

## Project Structure

```text
bytecity-night-watch-rs/
├── src/
│   ├── main.rs                 # Server bootstrap, Tokio runtime & graceful shutdown
│   ├── lib.rs                  # Library exports
│   ├── app.rs                  # Axum router (GET /health, POST /decide) & JSON error handling
│   ├── types.rs                # Event, response, rule AST, and core domain types
│   ├── validator.rs            # Schema, enum, positive-amount, and strict +06:00 validation
│   ├── canonical.rs            # Canonical JSON serializer for PAYLOAD_MISMATCH detection
│   ├── time.rs                 # Dhaka (+06:00) calendar days, hour keys, and whole-minute math
│   ├── rx.rs                   # Regex helpers (fancy-regex)
│   ├── compiler/
│   │   ├── keywords.rs         # Official keyword registry (8 built-in facts, 49 features, event fields)
│   │   └── parser.rs           # Deterministic Section 1.7 English-to-AST compiler
│   ├── engine/
│   │   ├── features.rs         # All 8 built-in facts & 49 sliding-window / history features
│   │   ├── evaluator.rs        # Strict-type & Unicode NFC condition AST evaluator
│   │   ├── ruleset.rs          # Priority/code-point sorting & multi-rule stop/continue semantics
│   │   └── ledger.rs           # 7-step banking pipeline, holds, freeze, INTERNAL transfers, verdicts
│   └── session/
│       ├── manager.rs          # Per-session lock, OOO sequencer, gap timer, idempotency, cleanup
│       ├── snapshot.rs         # Serializable session state snapshot
│       └── store.rs            # Batched SQLite persistence (rusqlite)
├── tests/
│   ├── night0.rs               # Official Night 0 replay (including OOO wave) & error/cleanup tests
│   ├── compiler.rs             # 118-rule compiler golden corpus verification
│   └── fixtures/               # Night_Watch_Night_0.json & compiler_golden.json
├── Cargo.toml
├── Cargo.lock
└── Dockerfile
```

---

## Build & Run

### Local (Rust Toolchain)
```bash
cargo test
cargo build --release
PORT=3000 ./target/release/night-watch
```

### Docker
```bash
docker build -t night-watch-rs .
docker run -d -p 3000:3000 -v night_watch_data:/app/data --name night-watch-rs night-watch-rs
```

---

## Environment Variables

| Variable | Default | Description |
|---|---|---|
| `PORT` | `3000` | HTTP listen port |
| `HOST` | `0.0.0.0` | Network interface bind address |
| `DB_PATH` | `data/night-watch.db` | SQLite database path (`:memory:` for in-memory) |
| `FLUSH_INTERVAL_MS` | `50` | Interval in ms for flushing dirty session snapshots to SQLite |
| `SESSION_ENDED_TTL_MIN` | `30` | Minutes to retain a session after `SESSION_END` |
| `SESSION_IDLE_TTL_MIN` | `180` | Minutes to retain an idle session before cleanup |
| `SESSION_SWEEP_INTERVAL_MIN` | `5` | Cleanup sweep interval in minutes (`0` disables) |
