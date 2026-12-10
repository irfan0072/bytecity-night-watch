//! Built-in facts (Rule Language §2.1) and the 49 history features (§2.2).

use crate::session::snapshot::ProcessedEvent;
use crate::time::{calendar_days_diff, dhaka_hour, whole_minutes};
use crate::types::*;
use serde_json::{json, Map, Value};
use std::collections::HashSet;

pub struct EvalContext<'a> {
    pub event: &'a Value,
    pub ts: i64,
    pub available_balance: i64,
    pub confirmed_fraud_payees: &'a [String],
    pub history: &'a [ProcessedEvent],
}

/// `event.<path>` lookup. `None` = absent, `Some(Null)` = present but null.
pub fn get_event_field(event: &Value, dotted: &str) -> Option<Value> {
    let path = dotted.strip_prefix("event.")?;
    get_path(event, path).cloned()
}

#[derive(Clone, Copy)]
enum Key {
    Account,
    Customer,
    Card,
    Device,
    Counterparty,
}

fn extract_key(ev: &Value, key: Key) -> Option<&str> {
    match key {
        Key::Account => get_str(ev, "account_id"),
        Key::Customer => get_str(ev, "customer.id"),
        Key::Card => get_str(ev, "card_id"),
        Key::Device => get_str(ev, "device_id"),
        Key::Counterparty => get_str(ev, "counterparty.account_id"),
    }
}

pub fn compute_builtin_fact(keyword: &str, ctx: &EvalContext) -> Value {
    let ev = ctx.event;
    let t = event_type(ev);
    let out = is_money_out(t);
    match keyword {
        "account.balance" if out => json!(ctx.available_balance),
        "txn.hour" if out => json!(dhaka_hour(get_str(ev, "ts").unwrap_or(""))),
        "txn.geo_is_home" if out => match (get_str(ev, "geo"), get_str(ev, "customer.home_geo")) {
            (Some(g), Some(h)) => json!(g == h),
            _ => Value::Null,
        },
        "txn.amount_pct_of_monthly_avg" if out => {
            match (get_int(ev, "amount"), get_int(ev, "customer.avg_monthly_out")) {
                (Some(a), Some(avg)) => json!(((a as i128 * 100) / (avg.max(1) as i128)) as i64),
                _ => Value::Null,
            }
        }
        "counterparty.is_new" if t == "TRANSFER" => json!(get_path(ev, "counterparty.first_seen").map_or(true, |v| v.is_null())),
        "counterparty.first_seen_days" if t == "TRANSFER" => match get_str(ev, "counterparty.first_seen") {
            Some(fs) => json!(calendar_days_diff(get_str(ev, "ts").unwrap_or(""), fs)),
            None => Value::Null,
        },
        "counterparty.confirmed_fraud" if t == "TRANSFER" => {
            let cp = get_str(ev, "counterparty.account_id").unwrap_or("");
            json!(ctx.confirmed_fraud_payees.iter().any(|p| p == cp))
        }
        "counterparty.mins_since_beneficiary_add" if t == "TRANSFER" => {
            let cust = get_str(ev, "customer.id");
            let cp = get_str(ev, "counterparty.account_id");
            for rec in ctx.history.iter().rev() {
                if event_type(&rec.event) == "BENEFICIARY_ADD"
                    && get_str(&rec.event, "customer.id") == cust
                    && get_str(&rec.event, "beneficiary.account_id") == cp
                {
                    return json!(whole_minutes(rec.ts, ctx.ts));
                }
            }
            Value::Null
        }
        _ => Value::Null,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Agg {
    Count,
    Sum,
    Max,
    Distinct,
    MinsSince,
    Latest,
}

#[derive(Clone, Copy)]
enum Filter {
    None,
    FailedLogin,
    SuccessLogin,
    BigDevOut,
    SmallCard,
    NewPayee,
}

struct Spec {
    agg: Agg,
    types: &'static [&'static str],
    key: Key,
    window: i64,
    include_current: bool,
    filter: Filter,
    /// Field read by `Distinct` and `Latest`.
    field: &'static str,
}

const OUT: &[&str] = OUTGOING_TYPES;

fn spec(agg: Agg, types: &'static [&'static str], key: Key, window: i64) -> Spec {
    Spec { agg, types, key, window, include_current: false, filter: Filter::None, field: "" }
}
fn inc(mut s: Spec) -> Spec {
    s.include_current = true;
    s
}
fn filt(mut s: Spec, f: Filter) -> Spec {
    s.filter = f;
    s
}
fn field(mut s: Spec, f: &'static str) -> Spec {
    s.field = f;
    s
}

fn feature_spec(name: &str) -> Option<Spec> {
    use Agg::*;
    use Key::*;
    Some(match name {
        "f.agents_90m" => field(inc(spec(Distinct, &["MFS_CASHOUT"], Account, 90)), "agent_id"),
        "f.bills_20m" => spec(Count, &["BILL_PAY"], Account, 20),
        "f.card_30m" => spec(Count, &["CARD_TXN"], Card, 30),
        "f.card_cnt_5m" => spec(Count, &["CARD_TXN"], Card, 5),
        "f.card_count_10m" => spec(Count, &["CARD_TXN"], Card, 10),
        "f.card_max_120m" => inc(spec(Max, &["CARD_TXN"], Card, 120)),
        "f.card_max_30m" => spec(Max, &["CARD_TXN"], Card, 30),
        "f.card_txn_15m" => spec(Count, &["CARD_TXN"], Card, 15),
        "f.cash_count_60m" => spec(Count, &["MFS_CASHOUT"], Customer, 60),
        "f.cash_max_45m" => spec(Max, &["MFS_CASHOUT"], Account, 45),
        "f.cashouts_10m" => spec(Count, &["MFS_CASHOUT"], Account, 10),
        "f.cp_senders_30m" => field(inc(spec(Distinct, &["TRANSFER"], Counterparty, 30)), "account_id"),
        "f.cust_amt_60m" => spec(Sum, &["TRANSFER", "LOGIN"], Customer, 60),
        "f.dev_big_60m" => filt(spec(Count, &["TRANSFER", "MFS_CASHOUT"], Device, 60), Filter::BigDevOut),
        "f.dev_fail_30m" => filt(spec(Count, &["LOGIN"], Device, 30), Filter::FailedLogin),
        "f.dev_people_60m" => field(spec(Distinct, &["LOGIN", "TRANSFER"], Device, 60), "customer.id"),
        "f.devices_60m" => field(spec(Distinct, &["LOGIN"], Customer, 60), "device_id"),
        "f.failed_25m" => filt(spec(Count, &["LOGIN"], Customer, 25), Filter::FailedLogin),
        "f.failed_logins_20m" => filt(spec(Count, &["LOGIN"], Customer, 20), Filter::FailedLogin),
        "f.failed_logins_30m" => filt(spec(Count, &["LOGIN"], Customer, 30), Filter::FailedLogin),
        "f.failed_logins_45m" => filt(spec(Count, &["LOGIN"], Customer, 45), Filter::FailedLogin),
        "f.failed_logins_60m" => filt(spec(Count, &["LOGIN"], Customer, 60), Filter::FailedLogin),
        "f.last_memo" => field(spec(Latest, &["TRANSFER"], Account, 0), "memo"),
        "f.last_out_memo" => field(spec(Latest, &["TRANSFER", "MFS_CASHOUT"], Account, 0), "memo"),
        "f.last_reset_method" => field(spec(Latest, &["PASSWORD_RESET"], Customer, 0), "method"),
        "f.mins_since_device_change" => spec(MinsSince, &["DEVICE_CHANGE"], Customer, 0),
        "f.mins_since_fail" => filt(spec(MinsSince, &["LOGIN"], Customer, 0), Filter::FailedLogin),
        "f.mins_since_login" => filt(spec(MinsSince, &["LOGIN"], Customer, 0), Filter::SuccessLogin),
        "f.mins_since_out" => spec(MinsSince, OUT, Account, 0),
        "f.mins_since_reset" => spec(MinsSince, &["PASSWORD_RESET"], Customer, 0),
        "f.mins_since_sim_swap" => spec(MinsSince, &["SIM_SWAP"], Customer, 0),
        "f.new_device" => field(spec(Latest, &["DEVICE_CHANGE"], Customer, 0), "new_device_id"),
        "f.out_cnt_60m" => spec(Count, OUT, Account, 60),
        "f.out_count_10m" => spec(Count, OUT, Account, 10),
        "f.out_count_15m" => spec(Count, OUT, Account, 15),
        "f.out_count_20m" => spec(Count, OUT, Account, 20),
        "f.out_count_25m" => spec(Count, OUT, Account, 25),
        "f.out_count_30m" => spec(Count, OUT, Account, 30),
        "f.out_new_sum_90m" => filt(spec(Sum, &["TRANSFER"], Account, 90), Filter::NewPayee),
        "f.out_sum_30m_inc" => inc(spec(Sum, OUT, Account, 30)),
        "f.out_sum_15m" => spec(Sum, OUT, Account, 15),
        "f.out_sum_30m" => spec(Sum, OUT, Account, 30),
        "f.out_sum_60m" => spec(Sum, OUT, Account, 60),
        "f.out_sum_90m" => spec(Sum, OUT, Account, 90),
        "f.payers_60m" => field(spec(Distinct, &["TRANSFER"], Counterparty, 60), "account_id"),
        "f.senders_15m" => field(inc(spec(Distinct, &["TRANSFER"], Counterparty, 15)), "account_id"),
        "f.senders_to_cp_60m" => field(inc(spec(Distinct, &["TRANSFER"], Counterparty, 60)), "account_id"),
        "f.small_card_10m" => filt(spec(Count, &["CARD_TXN"], Card, 10), Filter::SmallCard),
        "f.tr_max_60m" => spec(Max, &["TRANSFER"], Account, 60),
        _ => return None,
    })
}

fn passes(f: Filter, ev: &Value) -> bool {
    let t = event_type(ev);
    let success = get_path(ev, "success").and_then(|v| v.as_bool());
    let amount = get_int(ev, "amount");
    match f {
        Filter::None => true,
        Filter::FailedLogin => t == "LOGIN" && success == Some(false),
        Filter::SuccessLogin => t == "LOGIN" && success == Some(true),
        Filter::BigDevOut => (t == "TRANSFER" || t == "MFS_CASHOUT") && amount.map_or(false, |a| a >= 10000),
        Filter::SmallCard => t == "CARD_TXN" && amount.map_or(false, |a| a <= 100),
        Filter::NewPayee => t == "TRANSFER" && get_path(ev, "counterparty.first_seen").map_or(false, |v| v.is_null()),
    }
}

pub fn compute_feature(name: &str, ctx: &EvalContext) -> Value {
    let Some(sp) = feature_spec(name) else { return Value::Null };
    let Some(cur_key) = extract_key(ctx.event, sp.key) else { return Value::Null };

    let matches = |ev: &Value| -> bool {
        sp.types.contains(&event_type(ev)) && extract_key(ev, sp.key) == Some(cur_key) && passes(sp.filter, ev)
    };

    match sp.agg {
        Agg::MinsSince => {
            for rec in ctx.history.iter().rev() {
                if matches(&rec.event) {
                    return json!(whole_minutes(rec.ts, ctx.ts));
                }
            }
            return Value::Null;
        }
        Agg::Latest => {
            for rec in ctx.history.iter().rev() {
                if matches(&rec.event) {
                    return match get_path(&rec.event, sp.field) {
                        Some(v @ (Value::String(_) | Value::Number(_) | Value::Bool(_))) => v.clone(),
                        _ => Value::Null,
                    };
                }
            }
            return Value::Null;
        }
        _ => {}
    }

    let min_ts = ctx.ts - sp.window * 60;
    let mut qualifying: Vec<&Value> = ctx
        .history
        .iter()
        .filter(|r| r.ts >= min_ts && r.ts <= ctx.ts && matches(&r.event))
        .map(|r| &r.event)
        .collect();
    if sp.include_current && matches(ctx.event) {
        qualifying.push(ctx.event);
    }

    match sp.agg {
        Agg::Count => json!(qualifying.len()),
        Agg::Sum => json!(qualifying.iter().filter_map(|e| get_int(e, "amount")).sum::<i64>()),
        Agg::Max => qualifying.iter().filter_map(|e| get_int(e, "amount")).max().map_or(Value::Null, |m| json!(m)),
        Agg::Distinct => {
            let set: HashSet<&str> = qualifying.iter().filter_map(|e| get_str(e, sp.field)).collect();
            json!(set.len())
        }
        _ => Value::Null,
    }
}

/// Values of every fact/feature read by enabled rules, in first-reference order.
pub fn compute_facts(enabled: &[String], ctx: &EvalContext) -> Map<String, Value> {
    let mut out = Map::new();
    for k in enabled {
        let v = if k.starts_with("f.") { compute_feature(k, ctx) } else { compute_builtin_fact(k, ctx) };
        out.insert(k.clone(), v);
    }
    out
}
