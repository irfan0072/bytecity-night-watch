//! Replays the official Night 0 file (including its out-of-order wave) and checks every graded field.

use night_watch::session::manager::{CleanupOptions, Manager};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

fn manager() -> Arc<Manager> {
    Manager::open(":memory:", CleanupOptions { sweep_interval_ms: 0, ..Default::default() }).unwrap()
}

#[tokio::test]
async fn night0_matches_every_graded_field() {
    let raw = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/Night_Watch_Night_0.json")).unwrap();
    let night: Value = serde_json::from_str(&raw).unwrap();
    let deliveries = night["deliveries"].as_array().unwrap().clone();
    let waves = night["waves"].as_array().unwrap().clone();
    let by_seq: HashMap<i64, Value> = deliveries.iter().map(|d| (d["event"]["seq"].as_i64().unwrap(), d.clone())).collect();

    let m = manager();
    let mut done = HashSet::new();
    let mut results: HashMap<i64, (u16, Value)> = HashMap::new();

    for d in &deliveries {
        let seq = d["event"]["seq"].as_i64().unwrap();
        if done.contains(&seq) {
            continue;
        }
        if d["wave"] == "ooo" {
            let block = d["block"].as_u64().unwrap_or(0) as usize;
            let order: Vec<i64> = waves[block]["order"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect();
            let mut handles = Vec::new();
            for (idx, s) in order.iter().enumerate() {
                done.insert(*s);
                let ev = by_seq[s]["event"].clone();
                let m2 = m.clone();
                let s = *s;
                handles.push(tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(25 * idx as u64)).await;
                    let r = m2.decide(ev).await;
                    (s, r)
                }));
            }
            for h in handles {
                let (s, r) = h.await.unwrap();
                results.insert(s, (r.status, r.body));
            }
        } else {
            done.insert(seq);
            let r = m.decide(d["event"].clone()).await;
            results.insert(seq, (r.status, r.body));
        }
    }

    for exp in &deliveries {
        let seq = exp["event"]["seq"].as_i64().unwrap();
        let (status, body) = &results[&seq];
        let eb = &exp["body"];
        assert_eq!(*status as u64, exp["status"].as_u64().unwrap(), "status of seq {seq}");
        for k in ["decision", "reason_codes", "matched_rules", "actions", "balance_after", "facts", "error"] {
            assert_eq!(body.get(k), eb.get(k), "field {k} of seq {seq}");
        }
        if eb.get("explanation").is_some() {
            assert!(body["explanation"].as_str().map_or(false, |s| !s.is_empty()), "explanation of seq {seq}");
        }
    }
}

#[tokio::test]
async fn protocol_errors() {
    let m = manager();
    let r = m.decide(serde_json::json!([1, 2])).await;
    assert_eq!((r.status, r.body["error"].as_str()), (400, Some("MALFORMED_JSON")));
    let r = m.decide(serde_json::json!({"session_id": "x", "seq": 2, "type": "NOPE"})).await;
    assert_eq!((r.status, r.body["error"].as_str()), (400, Some("UNKNOWN_TYPE")));
    let r = m
        .decide(serde_json::json!({"session_id": "x", "seq": 2, "type": "SESSION_END",
            "ts": "2026-12-10T22:00:00+06:00", "received_at": "2026-12-10T22:00:00+06:00"}))
        .await;
    assert_eq!((r.status, r.body["error"].as_str()), (400, Some("UNKNOWN_SESSION")));
}

#[tokio::test]
async fn sweep_drops_ended_and_idle_nights_only() {
    use night_watch::session::manager::now_ms;
    let m = Manager::open(
        ":memory:",
        CleanupOptions { ended_ttl_ms: 1_000, idle_ttl_ms: 10_000, sweep_interval_ms: 0 },
    )
    .unwrap();
    let ts = "2026-12-10T22:00:00+06:00";
    let start = |sid: &str| {
        serde_json::json!({"session_id": sid, "seq": 1, "type": "SESSION_START", "ts": ts, "received_at": ts,
            "config": {"night_start": ts, "night_end": ts, "hold_capacity_per_hour": 1, "gap_timeout_ms": 1500,
                "accounts": [{"account_id": "A", "customer_id": "C", "balance": 10}],
                "rules": {"version": "v", "default": {"decision": "APPROVE", "reason": "NONE"}, "rules": []}}})
    };
    assert_eq!(m.decide(start("ENDED")).await.status, 200);
    assert_eq!(m.decide(start("OPEN")).await.status, 200);
    let end = serde_json::json!({"session_id": "ENDED", "seq": 2, "type": "SESSION_END", "ts": ts, "received_at": ts});
    assert_eq!(m.decide(end.clone()).await.status, 200);

    let now = now_ms();
    assert_eq!(m.sweep(now), 0, "nothing is old enough yet");
    assert_eq!(m.sweep(now + 2_000), 1, "ended night goes after ended_ttl");
    assert_eq!(m.decide(end).await.body["error"], "UNKNOWN_SESSION");
    assert_eq!(m.sweep(now + 20_000), 1, "open night goes after idle_ttl");
    assert_eq!(m.session_count(), 0);
}
