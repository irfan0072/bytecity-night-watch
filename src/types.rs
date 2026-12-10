//! Shared types: events are kept as JSON values (validated once), rules are a small AST.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const EVENT_TYPES: &[&str] = &[
    "ANALYST_VERDICT",
    "BENEFICIARY_ADD",
    "BILL_PAY",
    "CARD_TXN",
    "DEVICE_CHANGE",
    "LOGIN",
    "MFS_CASHOUT",
    "PASSWORD_RESET",
    "REMITTANCE_IN",
    "RULES_UPDATE",
    "SALARY_CREDIT",
    "SESSION_END",
    "SESSION_START",
    "SIM_SWAP",
    "TRANSFER",
];
pub const RAILS: &[&str] = &["NPSB", "BEFTN", "RTGS", "INTERNAL"];
pub const ENTRY_MODES: &[&str] = &["ONLINE", "POS"];
pub const VERDICTS: &[&str] = &["FRAUD", "LEGIT"];
pub const SEGMENTS: &[&str] = &["STUDENT", "SALARIED", "BUSINESS", "ELDERLY", "EXPAT_FAMILY", "GENERAL"];
pub const AGE_BANDS: &[&str] = &["18-25", "26-35", "36-45", "46-59", "60+"];
pub const DECISIONS: &[&str] = &["APPROVE", "HOLD", "DECLINE"];
pub const FRAUD_REASONS: &[&str] = &[
    "ACCOUNT_TAKEOVER",
    "MULE_ACTIVITY",
    "SOCIAL_ENGINEERING_SCAM",
    "CARD_TESTING",
    "DORMANT_REACTIVATION",
    "NONE",
];
pub const OUTGOING_TYPES: &[&str] = &["TRANSFER", "MFS_CASHOUT", "CARD_TXN", "BILL_PAY"];

pub fn is_money_in(t: &str) -> bool {
    t == "SALARY_CREDIT" || t == "REMITTANCE_IN"
}
pub fn is_money_out(t: &str) -> bool {
    OUTGOING_TYPES.contains(&t)
}
pub fn is_money(t: &str) -> bool {
    is_money_in(t) || is_money_out(t)
}

/// Integer view of a JSON number. Whole-valued floats count as integers (as in JSON.parse).
pub fn as_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i)
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f.fract() == 0.0 && f.abs() < 9.2e18 {
                    Some(f as i64)
                } else {
                    None
                }
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Reads a dotted path (`a.b.c`) from a JSON object. Absent → `None`.
pub fn get_path<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = v;
    for part in path.split('.') {
        cur = cur.as_object()?.get(part)?;
    }
    Some(cur)
}

pub fn get_str<'a>(v: &'a Value, path: &str) -> Option<&'a str> {
    get_path(v, path)?.as_str()
}

pub fn get_int(v: &Value, path: &str) -> Option<i64> {
    as_int(get_path(v, path)?)
}

pub fn event_type(v: &Value) -> &str {
    get_str(v, "type").unwrap_or("")
}

/// A validation / protocol error: HTTP status plus official error code.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    pub status: u16,
    pub code: &'static str,
}

impl ApiError {
    pub fn new(status: u16, code: &'static str) -> Self {
        ApiError { status, code }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HttpResult {
    pub status: u16,
    pub body: Value,
}

impl HttpResult {
    pub fn ok(body: Value) -> Self {
        HttpResult { status: 200, body }
    }
    pub fn err(e: &ApiError) -> Self {
        HttpResult { status: e.status, body: json!({ "error": e.code }) }
    }
}

pub fn ack() -> Value {
    json!({ "decision": "ACK", "reason_codes": ["NONE"], "matched_rules": [], "actions": [] })
}

// ---------- Rules ----------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Cond {
    Leaf { fact: String, op: String, value: Value },
    All { all: Vec<Cond> },
    Any { any: Vec<Cond> },
    Not { not: Box<Cond> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub decision: String,
    pub reason: String,
    pub freeze: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompiledRule {
    pub id: String,
    pub priority: i64,
    pub enabled: bool,
    pub when: Cond,
    pub then: Outcome,
    pub stop: bool,
    pub referenced_facts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleDefault {
    pub decision: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompiledRuleset {
    pub version: String,
    pub default: RuleDefault,
    pub rules: Vec<CompiledRule>,
    /// Built-in facts and features read by enabled rules (echoed in `facts`).
    pub enabled_facts: Vec<String>,
}
