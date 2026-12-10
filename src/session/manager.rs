//! Night (session) coordination: strict seq order, out-of-order buffering with gap timeouts,
//! duplicate replay, batched persistence and cleanup of finished nights.

use super::snapshot::{AccountState, ProcessedEvent, Snapshot, StoredResponse};
use super::store::Store;
use crate::canonical::canonical_json;
use crate::compiler::compile_ruleset;
use crate::engine::ledger::process_event;
use crate::time::parse_dhaka_ts;
use crate::types::*;
use crate::validator::validate_event;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[derive(Debug, Clone, Copy)]
pub struct CleanupOptions {
    /// Keep a night this long after SESSION_END so late duplicates still replay.
    pub ended_ttl_ms: i64,
    /// Drop a night with no activity for this long (covers a lost SESSION_END).
    pub idle_ttl_ms: i64,
    /// How often to sweep. 0 disables the sweep task.
    pub sweep_interval_ms: u64,
}

impl Default for CleanupOptions {
    fn default() -> Self {
        CleanupOptions { ended_ttl_ms: 30 * 60_000, idle_ttl_ms: 3 * 3_600_000, sweep_interval_ms: 5 * 60_000 }
    }
}

struct Pending {
    canonical: String,
    event: Value,
    waiters: Vec<oneshot::Sender<HttpResult>>,
}

struct State {
    snap: Snapshot,
    pending: BTreeMap<i64, Pending>,
    gap_deadlines: HashMap<i64, Instant>,
    timer: Option<JoinHandle<()>>,
    loaded_at_ms: i64,
    disposed: bool,
}

pub struct Coordinator {
    state: Mutex<State>,
    dirty: Arc<Dirty>,
}

/// Session ids whose snapshot changed since the last flush.
#[derive(Default)]
pub struct Dirty(Mutex<HashSet<String>>);

impl Dirty {
    fn mark(&self, id: &str) {
        self.0.lock().unwrap().insert(id.to_string());
    }
    fn take(&self) -> HashSet<String> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

enum Step {
    Done(HttpResult),
    Wait(oneshot::Receiver<HttpResult>),
}

fn internal_error() -> HttpResult {
    HttpResult { status: 500, body: json!({ "error": "INTERNAL_ERROR" }) }
}

impl Coordinator {
    fn new(snap: Snapshot, dirty: Arc<Dirty>) -> Arc<Coordinator> {
        Arc::new(Coordinator {
            state: Mutex::new(State {
                snap,
                pending: BTreeMap::new(),
                gap_deadlines: HashMap::new(),
                timer: None,
                loaded_at_ms: now_ms(),
                disposed: false,
            }),
            dirty,
        })
    }

    async fn handle(self: &Arc<Self>, event: Value, canonical: String) -> Result<HttpResult, ApiError> {
        let step = self.handle_locked(event, canonical)?;
        match step {
            Step::Done(r) => Ok(r),
            Step::Wait(rx) => Ok(rx.await.unwrap_or_else(|_| internal_error())),
        }
    }

    fn handle_locked(self: &Arc<Self>, event: Value, canonical: String) -> Result<Step, ApiError> {
        let mut st = self.state.lock().unwrap();
        if st.disposed {
            return Err(ApiError::new(400, "UNKNOWN_SESSION"));
        }
        let seq = get_int(&event, "seq").unwrap_or(0);
        let typ = event_type(&event);

        // 1. Account membership (does not take a seq turn).
        if is_money(typ) {
            let acc = get_str(&event, "account_id").unwrap_or("");
            if !st.snap.accounts.contains_key(acc) {
                return Err(ApiError::new(400, "UNKNOWN_ACCOUNT"));
            }
            if typ == "TRANSFER" && get_str(&event, "rail") == Some("INTERNAL") {
                let cp = get_str(&event, "counterparty.account_id").unwrap_or("");
                if !st.snap.accounts.contains_key(cp) {
                    return Err(ApiError::new(400, "UNKNOWN_ACCOUNT"));
                }
            }
        }

        // 2. Already processed: replay or mismatch.
        if let Some(stored) = st.snap.responses.get(&seq) {
            if stored.payload_canonical != canonical {
                return Err(ApiError::new(409, "PAYLOAD_MISMATCH"));
            }
            return Ok(Step::Done(HttpResult { status: stored.status, body: stored.body.clone() }));
        }

        // 3. Skipped by a gap timeout.
        if seq < st.snap.next_seq {
            return Err(ApiError::new(409, "STALE_SEQ"));
        }

        // 4. Already buffered: wait for the same result, or mismatch.
        if let Some(p) = st.pending.get_mut(&seq) {
            if p.canonical != canonical {
                return Err(ApiError::new(409, "PAYLOAD_MISMATCH"));
            }
            let (tx, rx) = oneshot::channel();
            p.waiters.push(tx);
            return Ok(Step::Wait(rx));
        }

        // 5. In order: process now, then drain what was waiting behind it.
        if seq == st.snap.next_seq {
            st.gap_deadlines.remove(&seq);
            let result = self.execute(&mut st, &event, canonical);
            st.snap.next_seq += 1;
            self.drain(&mut st);
            self.reschedule(&mut st);
            return Ok(Step::Done(result));
        }

        // 6. Early: buffer and start gap clocks for the missing seqs.
        let (tx, rx) = oneshot::channel();
        st.pending.insert(seq, Pending { canonical, event, waiters: vec![tx] });
        let deadline = Instant::now() + Duration::from_millis(st.snap.gap_timeout_ms.max(0) as u64);
        for k in st.snap.next_seq..seq {
            if !st.pending.contains_key(&k) && !st.gap_deadlines.contains_key(&k) {
                st.gap_deadlines.insert(k, deadline);
            }
        }
        st.gap_deadlines.remove(&seq);
        self.reschedule(&mut st);
        Ok(Step::Wait(rx))
    }

    fn execute(&self, st: &mut State, event: &Value, canonical: String) -> HttpResult {
        let out = process_event(&mut st.snap, event);
        st.snap.last_activity_ms = now_ms();
        if event_type(event) == "SESSION_END" {
            st.snap.ended_at_ms = Some(st.snap.last_activity_ms);
        }
        let seq = get_int(event, "seq").unwrap_or(0);
        st.snap
            .responses
            .insert(seq, StoredResponse { payload_canonical: canonical, status: out.status, body: out.body.clone() });
        self.dirty.mark(&st.snap.session_id);
        out
    }

    fn drain(&self, st: &mut State) {
        while let Some(p) = st.pending.remove(&st.snap.next_seq) {
            let seq = st.snap.next_seq;
            st.gap_deadlines.remove(&seq);
            let res = self.execute(st, &p.event, p.canonical);
            st.snap.next_seq += 1;
            for w in p.waiters {
                let _ = w.send(res.clone());
            }
        }
    }

    fn reschedule(self: &Arc<Self>, st: &mut State) {
        if let Some(t) = st.timer.take() {
            t.abort();
        }
        if st.pending.is_empty() {
            st.gap_deadlines.clear();
            return;
        }
        let next = st.snap.next_seq;
        let pending = &st.pending;
        st.gap_deadlines.retain(|k, _| *k >= next && !pending.contains_key(k));
        let Some(earliest) = st.gap_deadlines.values().min().copied() else { return };
        let weak: Weak<Coordinator> = Arc::downgrade(self);
        st.timer = Some(tokio::spawn(async move {
            tokio::time::sleep_until(earliest.into()).await;
            if let Some(c) = weak.upgrade() {
                c.on_gap_timeout();
            }
        }));
    }

    fn on_gap_timeout(self: &Arc<Self>) {
        let mut st = self.state.lock().unwrap();
        if st.disposed {
            return;
        }
        st.timer = None;
        let now = Instant::now() + Duration::from_millis(2);
        let mut skipped = false;
        while !st.pending.contains_key(&st.snap.next_seq) && !st.pending.is_empty() {
            let next = st.snap.next_seq;
            let due = st.gap_deadlines.get(&next).map_or(false, |d| *d <= now);
            if !due {
                break;
            }
            st.snap.skipped_seqs.push(next);
            st.gap_deadlines.remove(&next);
            st.snap.next_seq += 1;
            skipped = true;
        }
        if skipped {
            self.dirty.mark(&st.snap.session_id);
        }
        self.drain(&mut st);
        self.reschedule(&mut st);
    }

    fn evictable(st: &State, now: i64, opts: &CleanupOptions) -> bool {
        if !st.pending.is_empty() {
            return false;
        }
        if let Some(end) = st.snap.ended_at_ms {
            if now - end >= opts.ended_ttl_ms {
                return true;
            }
        }
        let last = if st.snap.last_activity_ms > 0 { st.snap.last_activity_ms } else { st.loaded_at_ms };
        now - last >= opts.idle_ttl_ms
    }

    /// Serialized snapshot, or `None` once the night was evicted.
    fn snapshot_json(&self) -> Option<String> {
        let st = self.state.lock().unwrap();
        if st.disposed {
            return None;
        }
        serde_json::to_string(&st.snap).ok()
    }
}

pub struct Manager {
    sessions: RwLock<HashMap<String, Arc<Coordinator>>>,
    store: Mutex<Store>,
    dirty: Arc<Dirty>,
    pub cleanup: CleanupOptions,
}

impl Manager {
    pub fn open(db_path: &str, cleanup: CleanupOptions) -> rusqlite::Result<Arc<Manager>> {
        let store = Store::open(db_path)?;
        let dirty = Arc::new(Dirty::default());
        let mut map = HashMap::new();
        for snap in store.load_all()? {
            map.insert(snap.session_id.clone(), Coordinator::new(snap, dirty.clone()));
        }
        Ok(Arc::new(Manager { sessions: RwLock::new(map), store: Mutex::new(store), dirty, cleanup }))
    }

    pub fn session_count(&self) -> usize {
        self.sessions.read().unwrap().len()
    }

    /// Validates and handles one raw `/decide` body.
    pub async fn decide(&self, body: Value) -> HttpResult {
        let head = match validate_event(&body) {
            Ok(h) => h,
            Err(e) => return HttpResult::err(&e),
        };
        // Organizer clarification: a duplicate may differ only in received_at, so it is left out of the comparison.
        let canonical = match &body {
            Value::Object(map) => {
                let mut m = map.clone();
                m.remove("received_at");
                canonical_json(&Value::Object(m))
            }
            other => canonical_json(other),
        };
        let coord = if head.typ == "SESSION_START" {
            match self.session_start(&head.session_id, &body, &canonical) {
                Ok(r) => return r,
                Err(existing) => existing,
            }
        } else {
            match self.sessions.read().unwrap().get(&head.session_id) {
                Some(c) => c.clone(),
                None => return HttpResult::err(&ApiError::new(400, "UNKNOWN_SESSION")),
            }
        };
        match coord.handle(body, canonical).await {
            Ok(r) => r,
            Err(e) => HttpResult::err(&e),
        }
    }

    /// Creates the night, or returns the existing coordinator (duplicate / mismatch handled there).
    fn session_start(&self, id: &str, event: &Value, canonical: &str) -> Result<HttpResult, Arc<Coordinator>> {
        let mut map = self.sessions.write().unwrap();
        if let Some(c) = map.get(id) {
            return Err(c.clone());
        }
        let cfg = event.get("config").cloned().unwrap_or(Value::Null);
        let mut accounts = HashMap::new();
        for a in cfg.get("accounts").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
            let account_id = get_str(&a, "account_id").unwrap_or("").to_string();
            accounts.insert(
                account_id.clone(),
                AccountState {
                    account_id,
                    customer_id: get_str(&a, "customer_id").unwrap_or("").to_string(),
                    available_balance: get_int(&a, "balance").unwrap_or(0),
                    reserved: 0,
                    frozen: false,
                },
            );
        }
        let ruleset = compile_ruleset(cfg.get("rules").unwrap_or(&Value::Null));
        let body = ack();
        let ts = parse_dhaka_ts(get_str(event, "ts").unwrap_or("")).unwrap_or(0);
        let now = now_ms();
        let snap = Snapshot {
            session_id: id.to_string(),
            night_start: get_str(&cfg, "night_start").unwrap_or("").to_string(),
            night_end: get_str(&cfg, "night_end").unwrap_or("").to_string(),
            hold_capacity_per_hour: get_int(&cfg, "hold_capacity_per_hour").unwrap_or(0),
            gap_timeout_ms: get_int(&cfg, "gap_timeout_ms").unwrap_or(1500),
            next_seq: 2,
            accounts,
            active_ruleset: ruleset,
            holds_by_hour: HashMap::new(),
            holds: HashMap::new(),
            confirmed_fraud_payees: vec![],
            history: vec![ProcessedEvent { seq: 1, ts, event: event.clone(), decision: "ACK".into() }],
            responses: HashMap::from([(
                1,
                StoredResponse { payload_canonical: canonical.to_string(), status: 200, body: body.clone() },
            )]),
            skipped_seqs: vec![],
            last_activity_ms: now,
            ended_at_ms: None,
        };
        map.insert(id.to_string(), Coordinator::new(snap, self.dirty.clone()));
        self.dirty.mark(id);
        Ok(HttpResult::ok(body))
    }

    /// Writes every changed night to SQLite in one transaction. Returns how many were written.
    pub fn flush(&self) -> usize {
        let mut store = self.store.lock().unwrap();
        let ids = self.dirty.take();
        let mut rows = Vec::with_capacity(ids.len());
        for id in ids {
            let coord = self.sessions.read().unwrap().get(&id).cloned();
            if let Some(json) = coord.and_then(|c| c.snapshot_json()) {
                rows.push((id, json));
            }
        }
        if let Err(e) = store.save_many(&rows) {
            eprintln!("[store] flush failed: {e}");
            for (id, _) in &rows {
                self.dirty.mark(id);
            }
            return 0;
        }
        rows.len()
    }

    /// Removes finished or abandoned nights from memory and the database. Returns how many.
    pub fn sweep(&self, now: i64) -> usize {
        let mut store = self.store.lock().unwrap();
        let candidates: Vec<(String, Arc<Coordinator>)> =
            self.sessions.read().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        let mut removed = 0;
        for (id, coord) in candidates {
            let mut st = coord.state.lock().unwrap();
            if st.disposed || !Coordinator::evictable(&st, now, &self.cleanup) {
                continue;
            }
            st.disposed = true;
            if let Some(t) = st.timer.take() {
                t.abort();
            }
            drop(st);
            self.sessions.write().unwrap().remove(&id);
            if let Err(e) = store.delete(&id) {
                eprintln!("[store] delete {id} failed: {e}");
            }
            removed += 1;
        }
        removed
    }
}
