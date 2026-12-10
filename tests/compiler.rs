//! Compiler spot checks. The full differential check against the TypeScript compiler is
//! the golden-corpus test at the end of this file.

use night_watch::compiler::{compile_rule, compile_rule_strict, RawRule};
use night_watch::types::Cond;
use serde_json::{json, Value};

fn rule(text: &str) -> RawRule {
    RawRule { id: "R".into(), priority: 1, enabled: true, text: text.into() }
}

fn when(text: &str) -> Value {
    serde_json::to_value(compile_rule_strict(&rule(text)).unwrap_or_else(|e| panic!("{e}: {text}")).when).unwrap()
}

#[test]
fn simple_threshold_and_outcome() {
    let r = compile_rule_strict(&rule(
        "If the transaction amount is at least 50000 Taka, hold it for analysts as a social engineering scam. Keep checking the rest.",
    ))
    .unwrap();
    assert_eq!(serde_json::to_value(&r.when).unwrap(), json!({"fact": "event.amount", "op": "gte", "value": 50000}));
    assert_eq!(r.then.decision, "HOLD");
    assert_eq!(r.then.reason, "SOCIAL_ENGINEERING_SCAM");
    assert!(!r.stop);
}

#[test]
fn freeze_and_stop() {
    let r = compile_rule_strict(&rule(
        "If the payee is a confirmed fraudster, decline it as mule activity and freeze the account. Don't check any further rules.",
    ))
    .unwrap();
    assert_eq!(serde_json::to_value(&r.when).unwrap(), json!({"fact": "counterparty.confirmed_fraud", "op": "eq", "value": true}));
    assert!(r.then.freeze && r.stop);
}

#[test]
fn windowed_feature_and_group() {
    assert_eq!(
        when("If both the customer has failed to log in 3 or more times in the 30 minutes before this event and the payee is new, decline it as an account takeover. Keep checking the rest."),
        json!({"all": [
            {"fact": "f.failed_logins_30m", "op": "gte", "value": 3},
            {"fact": "counterparty.is_new", "op": "eq", "value": true}
        ]})
    );
}

#[test]
fn quoted_values_and_lists() {
    assert_eq!(
        when(r#"If the memo contains any of these, ignoring case: "gift", "prize" or "lottery", hold it for analysts as a social engineering scam. Keep checking the rest."#),
        json!({"fact": "event.memo", "op": "contains_any", "value": ["gift", "prize", "lottery"]})
    );
    assert_eq!(
        when(r#"If the rail is one of "NPSB" or "RTGS" and the amount is more than 1000, hold it for analysts as mule activity. Keep checking the rest."#),
        json!({"all": [
            {"fact": "event.rail", "op": "in", "value": ["NPSB", "RTGS"]},
            {"fact": "event.amount", "op": "gt", "value": 1000}
        ]})
    );
}

#[test]
fn unreadable_rule_never_matches_instead_of_failing() {
    let r = compile_rule(&rule("Do something odd with this event."));
    assert_eq!(r.when, Cond::Any { any: vec![] });
}

/// Every rule text from the TypeScript test suites, compiled by the TypeScript compiler
/// (`tests/fixtures/compiler_golden.json`). The Rust compiler must produce the same rule.
#[test]
fn matches_typescript_compiler_on_golden_corpus() {
    let raw = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/compiler_golden.json")).unwrap();
    let cases: Vec<Value> = serde_json::from_str(&raw).unwrap();
    let mut failures = Vec::new();
    for c in &cases {
        let text = c["text"].as_str().unwrap();
        let r = compile_rule(&rule(text));
        let got = json!({
            "when": serde_json::to_value(&r.when).unwrap(),
            "then": serde_json::to_value(&r.then).unwrap(),
            "stop": r.stop,
            "referenced_facts": r.referenced_facts,
        });
        let want = json!({ "when": c["when"], "then": c["then"], "stop": c["stop"], "referenced_facts": c["referenced_facts"] });
        if got != want {
            failures.push(format!("TEXT: {text}\n  want: {want}\n  got:  {got}"));
        }
    }
    assert!(failures.is_empty(), "{} of {} differ:\n{}", failures.len(), cases.len(), failures.join("\n"));
}
