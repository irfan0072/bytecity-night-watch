//! Clarifications from the organizers:
//! 1. reason_codes holds reasons only from matched rules whose decision is the winning decision.
//! 2. A duplicate has the same session_id, seq and payload, except that received_at may differ.

use night_watch::session::manager::{CleanupOptions, Manager};
use serde_json::{json, Value};

fn t(m: u32) -> String {
    format!("2026-12-10T22:{m:02}:00+06:00")
}

fn start(sid: &str, received_at: &str) -> Value {
    json!({"session_id": sid, "seq": 1, "type": "SESSION_START", "ts": t(0), "received_at": received_at,
        "config": {"night_start": t(0), "night_end": t(59), "hold_capacity_per_hour": 5, "gap_timeout_ms": 1500,
            "accounts": [{"account_id": "A-1", "customer_id": "C-1", "balance": 100000}],
            "rules": {"version": "v1", "default": {"decision": "APPROVE", "reason": "NONE"}, "rules": [
                {"id": "R-HOLD", "priority": 10, "enabled": true, "text": "If the amount is 1000 or more, hold it as mule activity and keep checking the rest."},
                {"id": "R-DECL", "priority": 20, "enabled": true, "text": "If the amount is 5000 or more, decline it as an account takeover and keep checking the rest."},
                {"id": "R-DECL2", "priority": 30, "enabled": true, "text": "If the amount is 6000 or more, decline it as card testing and keep checking the rest."}
            ]}}})
}

fn transfer(sid: &str, seq: u32, amount: i64, received_at: &str) -> Value {
    json!({"session_id": sid, "seq": seq, "type": "TRANSFER", "ts": t(seq), "received_at": received_at,
        "customer": {"id": "C-1", "segment": "GENERAL", "age_band": "26-35", "account_age_days": 1000,
            "last_active_days": 5, "avg_monthly_out": 1000000, "home_geo": "Dhaka"},
        "account_id": "A-1", "amount": amount, "rail": "NPSB", "device_id": "D-1", "geo": "Dhaka",
        "counterparty": {"account_id": "X-1", "bank": "B", "name": "N", "first_seen": null}})
}

fn manager() -> std::sync::Arc<Manager> {
    Manager::open(":memory:", CleanupOptions { sweep_interval_ms: 0, ..Default::default() }).unwrap()
}

#[tokio::test]
async fn reasons_only_from_rules_with_the_winning_decision() {
    let m = manager();
    assert_eq!(m.decide(start("CLAR-1", &t(0))).await.status, 200);

    let both = m.decide(transfer("CLAR-1", 2, 5000, &t(2))).await.body;
    assert_eq!(both["decision"], "DECLINE");
    assert_eq!(both["matched_rules"], json!(["R-HOLD", "R-DECL"]));
    assert_eq!(both["reason_codes"], json!(["ACCOUNT_TAKEOVER"]));

    let three = m.decide(transfer("CLAR-1", 3, 7000, &t(3))).await.body;
    assert_eq!(three["matched_rules"], json!(["R-HOLD", "R-DECL", "R-DECL2"]));
    assert_eq!(three["reason_codes"], json!(["ACCOUNT_TAKEOVER", "CARD_TESTING"]));

    let hold = m.decide(transfer("CLAR-1", 4, 2000, &t(4))).await.body;
    assert_eq!(hold["decision"], "HOLD");
    assert_eq!(hold["reason_codes"], json!(["MULE_ACTIVITY"]));
}

#[tokio::test]
async fn redelivery_with_new_received_at_is_a_duplicate() {
    let m = manager();
    assert_eq!(m.decide(start("CLAR-2", &t(0))).await.status, 200);
    let first = m.decide(transfer("CLAR-2", 2, 2000, &t(2))).await;
    assert_eq!(first.status, 200);

    let again = m.decide(transfer("CLAR-2", 2, 2000, &t(30))).await;
    assert_eq!(again, first);

    let changed = m.decide(transfer("CLAR-2", 2, 2500, &t(2))).await;
    assert_eq!((changed.status, changed.body), (409, json!({"error": "PAYLOAD_MISMATCH"})));

    assert_eq!(m.decide(start("CLAR-2", &t(40))).await.status, 200);
}
