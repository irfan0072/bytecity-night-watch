//! Per-night state. Serialized whole to SQLite so a restart resumes every open night.

use crate::types::CompiledRuleset;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountState {
    pub account_id: String,
    pub customer_id: String,
    /// Opening balance plus credits, minus approved debits and open holds.
    pub available_balance: i64,
    /// Total held in open holds.
    pub reserved: i64,
    pub frozen: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HoldRecord {
    pub seq: i64,
    pub event_type: String,
    pub account_id: String,
    pub counterparty_account_id: Option<String>,
    pub rail: Option<String>,
    pub amount: i64,
    /// OPEN, RELEASED or CAPTURED.
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredResponse {
    pub payload_canonical: String,
    pub status: u16,
    pub body: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessedEvent {
    pub seq: i64,
    pub ts: i64,
    pub event: Value,
    pub decision: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub session_id: String,
    pub night_start: String,
    pub night_end: String,
    pub hold_capacity_per_hour: i64,
    pub gap_timeout_ms: i64,
    pub next_seq: i64,
    pub accounts: HashMap<String, AccountState>,
    pub active_ruleset: CompiledRuleset,
    /// Dhaka hour key ("YYYY-MM-DD HH") to holds used in that hour.
    pub holds_by_hour: HashMap<String, i64>,
    /// Seq to hold.
    pub holds: HashMap<i64, HoldRecord>,
    pub confirmed_fraud_payees: Vec<String>,
    /// Valid processed events in ascending seq order.
    pub history: Vec<ProcessedEvent>,
    /// Stored responses keyed by seq, for duplicate replay.
    pub responses: HashMap<i64, StoredResponse>,
    pub skipped_seqs: Vec<i64>,
    pub last_activity_ms: i64,
    pub ended_at_ms: Option<i64>,
}
