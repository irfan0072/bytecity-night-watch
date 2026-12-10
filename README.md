<div align="center">

# 🌃 BYTE CITY — Night Watch Engine

**Real-Time Banking Fraud Detection & Transaction Decision Engine**  
*RUET CSE Fest 2K27 · BYTE CITY AI Hackathon (Mission 01)*

[![Event](https://img.shields.io/badge/RUET%20CSE%20Fest%202K27-BYTE%20CITY-ff2e88?style=for-the-badge)](docs/API.md)
[![Runtime](https://img.shields.io/badge/Tokio-Async%20Multi--Core-00b4d8?style=for-the-badge)](#system-architecture)
[![Web](https://img.shields.io/badge/Axum-0.7-6366f1?style=for-the-badge)](#api-documentation)
[![Storage](https://img.shields.io/badge/SQLite-WAL%20Batched-10b981?style=for-the-badge)](#persistence--lifecycle)

[API Docs](docs/API.md) · [Architecture](#system-architecture) · [Decision Pipeline](#7-step-decision-pipeline) · [Deployment](#deployment-guidelines)

</div>

---

> [!IMPORTANT]
> Night Watch processes concurrent streams of simulated banking nights per isolated `session_id`, compiles natural-English fraud rules on the fly, recovers out-of-order network deliveries, and returns deterministic synchronous decisions (`APPROVE`, `HOLD`, `DECLINE`, `ACK`) well under the **8-second** per-request SLA.

---

## ✨ Core Capabilities

| Capability | What It Solves | Implementation |
|---|---|---|
| 🧠 **Deterministic English Compiler** | Translates live *Rule Language §1.7* texts in sub-millisecond time—zero LLM latency, resilient against partial rule failures | [`src/compiler/parser.rs`](src/compiler/parser.rs) |
| 📊 **Complete Fact & Feature Engine** | Evaluates all **8 built-in facts** & **49 sliding-window features** over `seq`-ordered history (including pre-`RULES_UPDATE` events) | [`src/engine/features.rs`](src/engine/features.rs) |
| 🏦 **7-Step Banking Ledger** | Enforces money-in, frozen accounts, available balance, Dhaka-hour `hold_capacity_per_hour`, `INTERNAL` transfers, & `ANALYST_VERDICT` | [`src/engine/ledger.rs`](src/engine/ledger.rs) |
| 🔀 **Out-of-Order & Idempotency** | Buffers early `seq`s up to `config.gap_timeout_ms`, drains contiguous waves, flags `409 STALE_SEQ`, & replays duplicates | [`src/session/manager.rs`](src/session/manager.rs) |
| ⚡ **Multi-Core + Batched WAL** | Per-session `Mutex<State>` across Tokio worker threads + batched 50 ms SQLite WAL flushes & graceful `SIGINT`/`SIGTERM` drain | [`src/session/store.rs`](src/session/store.rs) |
| 🧹 **48-Hour Lifecycle Safety** | Background sweep evicts expired ended/idle sessions to keep memory & disk bounded across long evaluation runs | [`src/app.rs`](src/app.rs) |

---

## 🏗️ System Architecture

```mermaid
flowchart TB
    Client(["🌐 Grader / Client Stream<br/>(Concurrent Nights · 30-Req Bursts)"])

    subgraph HTTP["1. HTTP & Validation Layer"]
        Router["Axum Router (src/app.rs)<br/>GET /health · POST /decide (5 MB limit)"]
        Validator["Schema Validator (src/validator.rs)<br/>15 Event Types · Enums · +06:00 Timestamps"]
    end

    subgraph Coord["2. Per-Session Coordinator (src/session/manager.rs)"]
        Lookup{"Session Exists?"}
        Lock["Per-Night Mutex<State><br/>(Parallel Across Nights)"]
        Idem{"Idempotency & Seq Check"}
        Buffer["OOO BTreeMap Buffer<br/>+ gap_timeout_ms Timer"]
    end

    subgraph Core["3. Compiler & Decision Engine"]
        Compiler["English-to-AST Compiler<br/>(src/compiler/parser.rs)"]
        Features["8 Facts & 49 Features<br/>(src/engine/features.rs)"]
        Ledger["7-Step Decision Pipeline<br/>(src/engine/ledger.rs)"]
    end

    subgraph Persist["4. Batched Persistence & Cleanup"]
        Dirty["Dirty Session Set"]
        Flusher["SQLite WAL Flusher<br/>(Every 50 ms + Shutdown)"]
        Sweeper["TTL Session Sweeper<br/>(Ended / Idle Cleanup)"]
    end

    Client -->|HTTP JSON| Router
    Router -->|400 MALFORMED_JSON| Client
    Router --> Validator
    Validator -->|400 Validation Error<br/>No State / Seq Mutated| Client
    Validator --> Lookup
    Lookup -->|400 UNKNOWN_SESSION| Client
    Lookup -->|SESSION_START / Found| Lock
    Lock --> Idem
    Idem -->|Duplicate| Client
    Idem -->|409 PAYLOAD_MISMATCH / STALE_SEQ| Client
    Idem -->|seq > next_seq| Buffer
    Buffer -->|Drains on Gap Fill / Timeout| Core
    Idem -->|seq == next_seq| Core
    Compiler --> Ledger
    Features --> Ledger
    Ledger -->|200 Decision / 422| Client
    Ledger --> Dirty
    Dirty --> Flusher
    Sweeper --> Lock
```

### Out-of-Order & Idempotency Flow

```mermaid
sequenceDiagram
    participant G as Grader
    participant M as Session Coordinator
    participant E as Engine & Ledger

    G->>M: POST /decide (seq=4, arrives early)
    Note over M: seq > next_seq (3)<br/>Buffer seq=4 & start gap_timeout_ms (1500 ms)
    G->>M: POST /decide (seq=3, arrives in 80 ms)
    M->>E: Execute seq=3
    E-->>M: 200 Response (seq=3)
    M->>E: Drain contiguous seq=4
    E-->>M: 200 Response (seq=4)
    M-->>G: Return seq=3 & seq=4 responses
    G->>M: POST /decide (seq=3, retry with new received_at)
    M-->>G: Replay exact stored 200 response for seq=3
```

---

## ⚙️ 7-Step Decision Pipeline

Every valid, non-duplicate money event flows through [`src/engine/ledger.rs`](src/engine/ledger.rs) in strict order:

```text
  [1] Money In? (SALARY_CREDIT / REMITTANCE_IN)
       └─► Credit available_balance (even if frozen) ──► APPROVE ["NONE"]
  [2] Account Frozen?
       └─► DECLINE ["ACCOUNT_FROZEN"]
  [3] Available Balance < Amount?
       └─► DECLINE ["INSUFFICIENT_FUNDS"]
  [4] Live Ruleset Evaluation (Priority asc, tie-break by id code-point)
       └─► Compute only facts/features read by enabled rules
       └─► Winning severity: DECLINE > HOLD > APPROVE (stop=true halts chain)
  [5] Hold Capacity Check (Dhaka +06:00 hour)
       └─► If HOLD & capacity exhausted ──► override to APPROVE ["HOLD_CAPACITY_EXCEEDED"]
  [6] Freeze Action
       └─► If final DECLINE & matched DECLINE rule has freeze=true ──► FREEZE account
  [7] Apply Ledger & Store
       └─► APPROVE: debit sender (+ credit receiver if INTERNAL)
       └─► HOLD: reserve funds, increment hour capacity, record OPEN hold
       └─► DECLINE: no balance change
```

> [!TIP]
> **Analyst Verdicts (`ANALYST_VERDICT`)**: A `FRAUD` verdict on any `TRANSFER` permanently flags `counterparty.confirmed_fraud = true` for future transfers to that payee. On an `OPEN` hold, `FRAUD` releases reserved funds back to the sender, while `LEGIT` captures them (and credits the receiver on `INTERNAL` transfers).

---

## 📖 API Documentation

Full endpoint specifications, request envelopes, all **15 event types**, response schemas, and all **9 error codes** (`400`, `409`, `422`) are documented in **[docs/API.md](docs/API.md)**.

| Endpoint | Method | Success Response |
|---|---|---|
| `/health` | `GET` | `200 {"status":"ok"}` |
| `/decide` | `POST` | `200` Decision JSON (`APPROVE` / `HOLD` / `DECLINE` / `ACK`) or `400`/`409`/`422` `{"error":"<CODE>"}` |

---

## 📁 Project Structure

<details>
<summary><strong>Click to expand repository layout</strong></summary>

```text
bytecity-night-watch-rs/
├── docs/
│   └── API.md                  # Full HTTP API & Schema Reference
├── src/
│   ├── main.rs                 # Server bootstrap, Tokio runtime & graceful shutdown
│   ├── lib.rs                  # Library crate exports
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

</details>

---

## 🔧 Environment Variables

| Variable | Default | Purpose |
|---|---|---|
| `PORT` | `3000` | HTTP listen port |
| `HOST` | `0.0.0.0` | Network interface bind address |
| `DB_PATH` | `data/night-watch.db` | SQLite WAL file path (`:memory:` for in-memory) |
| `FLUSH_INTERVAL_MS` | `50` | Batched SQLite flush cadence in milliseconds |
| `SESSION_ENDED_TTL_MIN` | `30` | Minutes to retain ended sessions for duplicate replay |
| `SESSION_IDLE_TTL_MIN` | `180` | Minutes before idle sessions are swept |
| `SESSION_SWEEP_INTERVAL_MIN` | `5` | Background cleanup sweep interval (`0` disables) |

---

## 🧪 Local Development & Testing

```bash
# Run all unit, compiler golden, Night 0, and clarification tests
cargo test

# Build optimized release binary (opt-level 3 + LTO)
cargo build --release

# Start the server
PORT=3000 DB_PATH=data/night-watch.db ./target/release/night-watch
```

---

## 🚀 Deployment Guidelines

### Option A — Docker (Recommended)
The multi-stage [`Dockerfile`](Dockerfile) compiles an LTO release binary and runs it on `debian:bookworm-slim` with `/app/data` mounted for SQLite WAL persistence:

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

### Option B — Cloud PaaS (Render · Railway · Fly.io)
1. Deploy directly from this repository using the **Docker** runtime.
2. Mount a **Persistent Volume** at `/app/data` and set `DB_PATH=/app/data/night-watch.db`.
3. Set `HOST=0.0.0.0` and `FLUSH_INTERVAL_MS=50`.
4. Set the health check path to `/health` (expects `200 {"status":"ok"}`).
5. Keep the instance **always-on** (no sleep/scale-to-zero) for the full 48-hour evaluation window.

### Option C — VPS + HTTPS Reverse Proxy (Caddy / Nginx)

<details>
<summary><strong>Caddy & Nginx TLS Configuration Snippets</strong></summary>

**Caddy (automatic Let's Encrypt HTTPS):**
```caddyfile
your-domain.example.com {
    reverse_proxy 127.0.0.1:3000
}
```

**Nginx:**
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

</details>

### Production Readiness Checklist
- [ ] `GET https://<your-domain>/health` returns `200 {"status":"ok"}` within 90s
- [ ] Persistent volume mounted at `/app/data` (`DB_PATH=/app/data/night-watch.db`)
- [ ] `POST https://<your-domain>/decide` responds cleanly under 8s
- [ ] Restart policy (`--restart unless-stopped`) enabled for 48-hour uptime
