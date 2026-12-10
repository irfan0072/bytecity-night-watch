//! Request validation against the official request schema (Problem Statement §7, §8.4).

use crate::time::{parse_date_days, parse_dhaka_ts};
use crate::types::*;
use serde_json::{Map, Value};

type Obj = Map<String, Value>;
type R<T> = Result<T, ApiError>;

fn missing() -> ApiError {
    ApiError::new(400, "MISSING_FIELD")
}
fn invalid() -> ApiError {
    ApiError::new(400, "INVALID_FIELD")
}

fn require_key<'a>(o: &'a Obj, k: &str, allow_null: bool) -> R<&'a Value> {
    match o.get(k) {
        None => Err(missing()),
        Some(Value::Null) if !allow_null => Err(missing()),
        Some(v) => Ok(v),
    }
}

fn require_string<'a>(o: &'a Obj, k: &str) -> R<&'a str> {
    match require_key(o, k, false)? {
        Value::String(s) if !s.is_empty() => Ok(s),
        _ => Err(invalid()),
    }
}

fn require_int(o: &Obj, k: &str, min: Option<i64>) -> R<i64> {
    let v = as_int(require_key(o, k, false)?).ok_or_else(invalid)?;
    if let Some(m) = min {
        if v < m {
            return Err(invalid());
        }
    }
    Ok(v)
}

fn require_bool(o: &Obj, k: &str) -> R<bool> {
    require_key(o, k, false)?.as_bool().ok_or_else(invalid)
}

fn require_ts(o: &Obj, k: &str) -> R<()> {
    let s = require_string(o, k)?;
    parse_dhaka_ts(s).map(|_| ()).ok_or_else(invalid)
}

fn require_object<'a>(o: &'a Obj, k: &str) -> R<&'a Obj> {
    require_key(o, k, false)?.as_object().ok_or_else(invalid)
}

fn require_enum(o: &Obj, k: &str, allowed: &[&str]) -> R<()> {
    let s = require_string(o, k)?;
    if allowed.contains(&s) {
        Ok(())
    } else {
        Err(invalid())
    }
}

fn validate_customer(o: &Obj) -> R<()> {
    let c = require_object(o, "customer")?;
    require_string(c, "id")?;
    require_enum(c, "segment", SEGMENTS)?;
    require_enum(c, "age_band", AGE_BANDS)?;
    require_int(c, "account_age_days", Some(0))?;
    require_int(c, "last_active_days", Some(0))?;
    require_int(c, "avg_monthly_out", Some(0))?;
    require_string(c, "home_geo")?;
    Ok(())
}

fn validate_memo(o: &Obj) -> R<()> {
    match o.get("memo") {
        None | Some(Value::Null) | Some(Value::String(_)) => Ok(()),
        _ => Err(invalid()),
    }
}

fn validate_counterparty(o: &Obj) -> R<()> {
    let cp = require_object(o, "counterparty")?;
    require_string(cp, "account_id")?;
    require_string(cp, "bank")?;
    require_string(cp, "name")?;
    match require_key(cp, "first_seen", true)? {
        Value::Null => Ok(()),
        Value::String(s) if parse_date_days(s).is_some() => Ok(()),
        _ => Err(invalid()),
    }
}

fn validate_ruleset(r: &Obj) -> R<()> {
    require_string(r, "version")?;
    let d = require_object(r, "default")?;
    require_enum(d, "decision", DECISIONS)?;
    require_enum(d, "reason", FRAUD_REASONS)?;
    let rules = require_key(r, "rules", false)?.as_array().ok_or_else(invalid)?;
    for rule in rules {
        let ro = rule.as_object().ok_or_else(invalid)?;
        require_string(ro, "id")?;
        require_int(ro, "priority", None)?;
        require_bool(ro, "enabled")?;
        require_string(ro, "text")?;
    }
    Ok(())
}

fn validate_config(o: &Obj) -> R<()> {
    let cfg = require_object(o, "config")?;
    require_ts(cfg, "night_start")?;
    require_ts(cfg, "night_end")?;
    require_int(cfg, "hold_capacity_per_hour", Some(0))?;
    require_int(cfg, "gap_timeout_ms", Some(1))?;
    let accounts = require_key(cfg, "accounts", false)?.as_array().ok_or_else(invalid)?;
    for a in accounts {
        let ao = a.as_object().ok_or_else(invalid)?;
        require_string(ao, "account_id")?;
        require_string(ao, "customer_id")?;
        require_int(ao, "balance", Some(0))?;
    }
    validate_ruleset(require_object(cfg, "rules")?)
}

/// The fields every caller needs after validation.
#[derive(Debug, Clone)]
pub struct EventHead {
    pub session_id: String,
    pub seq: i64,
    pub typ: String,
}

/// Validates a parsed body. Each failure maps to the official status and error code.
pub fn validate_event(body: &Value) -> R<EventHead> {
    let o = body.as_object().ok_or(ApiError::new(400, "MALFORMED_JSON"))?;
    let session_id = require_string(o, "session_id")?.to_string();
    let seq = require_int(o, "seq", Some(1))?;
    let typ = match require_key(o, "type", false)? {
        Value::String(s) => s.clone(),
        _ => return Err(invalid()),
    };
    if !EVENT_TYPES.contains(&typ.as_str()) {
        return Err(ApiError::new(400, "UNKNOWN_TYPE"));
    }
    require_ts(o, "ts")?;
    require_ts(o, "received_at")?;

    match typ.as_str() {
        "SESSION_START" => {
            if seq != 1 {
                return Err(invalid());
            }
            validate_config(o)?;
        }
        "SESSION_END" => {}
        "RULES_UPDATE" => validate_ruleset(require_object(o, "rules")?)?,
        "LOGIN" => {
            validate_customer(o)?;
            require_string(o, "device_id")?;
            require_string(o, "geo")?;
            require_bool(o, "success")?;
        }
        "DEVICE_CHANGE" => {
            validate_customer(o)?;
            require_string(o, "old_device_id")?;
            require_string(o, "new_device_id")?;
        }
        "SIM_SWAP" => validate_customer(o)?,
        "PASSWORD_RESET" => {
            validate_customer(o)?;
            require_string(o, "device_id")?;
            require_string(o, "method")?;
        }
        "BENEFICIARY_ADD" => {
            validate_customer(o)?;
            let b = require_object(o, "beneficiary")?;
            require_string(b, "account_id")?;
            require_string(b, "bank")?;
            require_string(b, "name")?;
        }
        "TRANSFER" => {
            validate_customer(o)?;
            require_string(o, "account_id")?;
            require_int(o, "amount", Some(1))?;
            require_enum(o, "rail", RAILS)?;
            require_string(o, "device_id")?;
            require_string(o, "geo")?;
            validate_counterparty(o)?;
            validate_memo(o)?;
        }
        "MFS_CASHOUT" => {
            validate_customer(o)?;
            require_string(o, "account_id")?;
            require_int(o, "amount", Some(1))?;
            require_string(o, "agent_id")?;
            require_string(o, "geo")?;
            validate_memo(o)?;
        }
        "CARD_TXN" => {
            validate_customer(o)?;
            require_string(o, "account_id")?;
            require_int(o, "amount", Some(1))?;
            require_string(o, "card_id")?;
            let m = require_object(o, "merchant")?;
            require_string(m, "id")?;
            require_string(m, "category")?;
            require_string(m, "country")?;
            require_enum(o, "entry_mode", ENTRY_MODES)?;
        }
        "BILL_PAY" => {
            validate_customer(o)?;
            require_string(o, "account_id")?;
            require_int(o, "amount", Some(1))?;
            require_string(o, "biller_category")?;
        }
        "SALARY_CREDIT" => {
            validate_customer(o)?;
            require_string(o, "account_id")?;
            require_int(o, "amount", Some(1))?;
            require_string(o, "source")?;
        }
        "REMITTANCE_IN" => {
            validate_customer(o)?;
            require_string(o, "account_id")?;
            require_int(o, "amount", Some(1))?;
            require_string(o, "source_country")?;
        }
        "ANALYST_VERDICT" => {
            require_int(o, "ref_seq", Some(1))?;
            require_enum(o, "verdict", VERDICTS)?;
        }
        _ => {}
    }
    Ok(EventHead { session_id, seq, typ })
}
