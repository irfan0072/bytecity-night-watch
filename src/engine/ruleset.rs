//! Runs a compiled ruleset against one event: matched rules, combined decision, reasons, freeze.

use super::evaluator::evaluate;
use super::features::{compute_facts, get_event_field, EvalContext};
use crate::types::CompiledRuleset;
use serde_json::{Map, Value};

pub struct RulesetResult {
    pub decision: String,
    pub reason_codes: Vec<String>,
    pub matched_rules: Vec<String>,
    pub freeze_candidate: bool,
    pub facts: Map<String, Value>,
}

fn severity(d: &str) -> u8 {
    match d {
        "DECLINE" => 3,
        "HOLD" => 2,
        _ => 1,
    }
}

pub fn evaluate_ruleset(rs: &CompiledRuleset, ctx: &EvalContext) -> RulesetResult {
    let facts = compute_facts(&rs.enabled_facts, ctx);
    let lookup = |k: &str| -> Option<Value> {
        if k.starts_with("event.") {
            get_event_field(ctx.event, k)
        } else {
            Some(facts.get(k).cloned().unwrap_or(Value::Null))
        }
    };

    let mut matched = Vec::new();
    for rule in rs.rules.iter().filter(|r| r.enabled) {
        if evaluate(&rule.when, &lookup) {
            matched.push(rule);
            if rule.stop {
                break;
            }
        }
    }

    if matched.is_empty() {
        return RulesetResult {
            decision: rs.default.decision.clone(),
            reason_codes: vec![rs.default.reason.clone()],
            matched_rules: vec![],
            freeze_candidate: false,
            facts,
        };
    }

    let decision = matched
        .iter()
        .map(|r| r.then.decision.as_str())
        .fold(matched[0].then.decision.as_str(), |acc, d| if severity(d) > severity(acc) { d } else { acc })
        .to_string();

    let mut reasons: Vec<String> = Vec::new();
    // Organizer clarification: reasons come only from matched rules whose decision is the winning one.
    for r in matched.iter().filter(|r| r.then.decision == decision) {
        if r.then.reason != "NONE" && !reasons.contains(&r.then.reason) {
            reasons.push(r.then.reason.clone());
        }
    }
    if reasons.is_empty() {
        reasons.push("NONE".into());
    }
    let freeze_candidate = decision == "DECLINE" && matched.iter().any(|r| r.then.decision == "DECLINE" && r.then.freeze);

    RulesetResult {
        decision,
        reason_codes: reasons,
        matched_rules: matched.iter().map(|r| r.id.clone()).collect(),
        freeze_candidate,
        facts,
    }
}
