//! Applies one in-order event to a night: the decision pipeline of Problem Statement §5.

use super::features::EvalContext;
use super::ruleset::evaluate_ruleset;
use crate::compiler::compile_ruleset;
use crate::session::snapshot::{HoldRecord, ProcessedEvent, Snapshot};
use crate::time::{dhaka_hour_key, parse_dhaka_ts};
use crate::types::*;
use serde_json::{json, Map, Value};

fn fact_text(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn facts_summary(facts: &Map<String, Value>) -> String {
    if facts.is_empty() {
        return "none".into();
    }
    facts.iter().map(|(k, v)| format!("{k}={}", fact_text(v))).collect::<Vec<_>>().join(", ")
}

fn push(s: &mut Snapshot, seq: i64, ts: i64, event: &Value, decision: &str) {
    s.history.push(ProcessedEvent { seq, ts, event: event.clone(), decision: decision.into() });
}

pub fn process_event(s: &mut Snapshot, event: &Value) -> HttpResult {
    let ts = parse_dhaka_ts(get_str(event, "ts").unwrap_or("")).unwrap_or(0);
    let seq = get_int(event, "seq").unwrap_or(0);
    let typ = event_type(event).to_string();

    match typ.as_str() {
        "SESSION_END" | "LOGIN" | "DEVICE_CHANGE" | "SIM_SWAP" | "PASSWORD_RESET" | "BENEFICIARY_ADD" => {
            push(s, seq, ts, event, "ACK");
            return HttpResult::ok(ack());
        }
        "RULES_UPDATE" => {
            // Per-rule fault isolation means compile never fails here.
            s.active_ruleset = compile_ruleset(event.get("rules").unwrap_or(&Value::Null));
            push(s, seq, ts, event, "ACK");
            return HttpResult::ok(ack());
        }
        "ANALYST_VERDICT" => {
            let verdict = get_str(event, "verdict").unwrap_or("");
            let ref_seq = get_int(event, "ref_seq").unwrap_or(0);
            if verdict == "FRAUD" {
                if let Some(rec) = s.history.iter().find(|h| h.seq == ref_seq) {
                    if event_type(&rec.event) == "TRANSFER" {
                        if let Some(cp) = get_str(&rec.event, "counterparty.account_id") {
                            if !s.confirmed_fraud_payees.iter().any(|p| p == cp) {
                                s.confirmed_fraud_payees.push(cp.to_string());
                            }
                        }
                    }
                }
            }
            if let Some(hold) = s.holds.get_mut(&ref_seq) {
                if hold.status == "OPEN" {
                    let (acc_id, amount) = (hold.account_id.clone(), hold.amount);
                    let internal_rx = if hold.event_type == "TRANSFER" && hold.rail.as_deref() == Some("INTERNAL") {
                        hold.counterparty_account_id.clone()
                    } else {
                        None
                    };
                    if verdict == "FRAUD" {
                        hold.status = "RELEASED".into();
                        if let Some(a) = s.accounts.get_mut(&acc_id) {
                            a.reserved -= amount;
                            a.available_balance += amount;
                        }
                    } else {
                        hold.status = "CAPTURED".into();
                        if let Some(a) = s.accounts.get_mut(&acc_id) {
                            a.reserved -= amount;
                        }
                        if let Some(rx) = internal_rx.and_then(|id| s.accounts.get_mut(&id)) {
                            rx.available_balance += amount;
                        }
                    }
                }
            }
            push(s, seq, ts, event, "ACK");
            return HttpResult::ok(ack());
        }
        _ => {}
    }

    let acc_id = get_str(event, "account_id").unwrap_or("").to_string();
    let amt = get_int(event, "amount").unwrap_or(0);

    if is_money_in(&typ) {
        let acc = s.accounts.get_mut(&acc_id).expect("account checked before processing");
        acc.available_balance += amt;
        let bal = acc.available_balance;
        push(s, seq, ts, event, "APPROVE");
        return HttpResult::ok(json!({
            "decision": "APPROVE",
            "reason_codes": ["NONE"],
            "matched_rules": [],
            "actions": [],
            "balance_after": bal,
            "explanation": format!("APPROVE incoming {typ} of {amt} Taka to {acc_id}; available balance is {bal}."),
        }));
    }

    // Money out: frozen, funds, rules, hold capacity, freeze, apply.
    let (frozen, avail) = {
        let a = &s.accounts[&acc_id];
        (a.frozen, a.available_balance)
    };
    if frozen {
        push(s, seq, ts, event, "DECLINE");
        return HttpResult::ok(json!({
            "decision": "DECLINE",
            "reason_codes": ["ACCOUNT_FROZEN"],
            "matched_rules": [],
            "actions": [],
            "balance_after": avail,
            "explanation": format!("DECLINE {typ} of {amt} Taka: account {acc_id} is frozen (ACCOUNT_FROZEN)."),
        }));
    }
    if avail < amt {
        push(s, seq, ts, event, "DECLINE");
        return HttpResult::ok(json!({
            "decision": "DECLINE",
            "reason_codes": ["INSUFFICIENT_FUNDS"],
            "matched_rules": [],
            "actions": [],
            "balance_after": avail,
            "explanation": format!("DECLINE {typ} of {amt} Taka: available balance {avail} is lower than {amt} (INSUFFICIENT_FUNDS)."),
        }));
    }

    let res = evaluate_ruleset(
        &s.active_ruleset,
        &EvalContext {
            event,
            ts,
            available_balance: avail,
            confirmed_fraud_payees: &s.confirmed_fraud_payees,
            history: &s.history,
        },
    );
    let mut decision = res.decision.clone();
    let mut reasons = res.reason_codes.clone();

    let hour_key = dhaka_hour_key(get_str(event, "ts").unwrap_or(""));
    if decision == "HOLD" && *s.holds_by_hour.get(&hour_key).unwrap_or(&0) >= s.hold_capacity_per_hour {
        decision = "APPROVE".into();
        reasons = vec!["HOLD_CAPACITY_EXCEEDED".into()];
    }

    let mut actions = Vec::new();
    if decision == "DECLINE" && res.freeze_candidate {
        actions.push(json!({ "type": "FREEZE", "account_id": acc_id }));
        s.accounts.get_mut(&acc_id).unwrap().frozen = true;
    }

    let is_transfer = typ == "TRANSFER";
    let rail = get_str(event, "rail").map(str::to_string);
    let cp = get_str(event, "counterparty.account_id").map(str::to_string);
    if decision == "APPROVE" {
        s.accounts.get_mut(&acc_id).unwrap().available_balance -= amt;
        if is_transfer && rail.as_deref() == Some("INTERNAL") {
            if let Some(rx) = cp.as_ref().and_then(|id| s.accounts.get_mut(id)) {
                rx.available_balance += amt;
            }
        }
    } else if decision == "HOLD" {
        let a = s.accounts.get_mut(&acc_id).unwrap();
        a.available_balance -= amt;
        a.reserved += amt;
        *s.holds_by_hour.entry(hour_key).or_insert(0) += 1;
        s.holds.insert(
            seq,
            HoldRecord {
                seq,
                event_type: typ.clone(),
                account_id: acc_id.clone(),
                counterparty_account_id: if is_transfer { cp } else { None },
                rail: if is_transfer { rail } else { None },
                amount: amt,
                status: "OPEN".into(),
            },
        );
    }
    push(s, seq, ts, event, &decision);

    let rule_part = if res.matched_rules.is_empty() {
        "by default rule".to_string()
    } else {
        format!("by {}", res.matched_rules.join(", "))
    };
    let explanation = format!("{decision} {rule_part} ({}); facts: {}.", reasons.join(", "), facts_summary(&res.facts));
    HttpResult::ok(json!({
        "decision": decision,
        "reason_codes": reasons,
        "matched_rules": res.matched_rules,
        "actions": actions,
        "balance_after": s.accounts[&acc_id].available_balance,
        "facts": Value::Object(res.facts),
        "explanation": explanation,
    }))
}
