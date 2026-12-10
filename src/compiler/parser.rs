//! Deterministic English-to-rule compiler (Rule Language §1.7 conventions, §2 keyword table).
//! Line-for-line port of the TypeScript compiler, so both services compile every text the same way.

use super::keywords::is_known_non_event_fact;
use crate::rx::{clean, exec, match_len, prev_char, replace1, split, test};
use crate::types::*;
use serde_json::{json, Value};

type R<T> = Result<T, String>;

const UNPARSED_FACT: &str = "__unparsed__";

// ---------- Text helpers ----------

/// Replaces double-quoted literals with `__STR_i__` placeholders, keeping their exact text.
fn mask_quoted_strings(input: &str) -> R<(String, Vec<String>)> {
    let chars: Vec<char> = input.chars().collect();
    let mut strings = Vec::new();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '"' {
            let mut j = i + 1;
            let mut val = String::new();
            let mut closed = false;
            while j < chars.len() {
                if chars[j] == '\\' && j + 1 < chars.len() && (chars[j + 1] == '"' || chars[j + 1] == '\\') {
                    val.push(chars[j + 1]);
                    j += 2;
                    continue;
                }
                if chars[j] == '"' {
                    closed = true;
                    j += 1;
                    break;
                }
                val.push(chars[j]);
                j += 1;
            }
            if !closed {
                return Err("Unclosed string literal in rule text".into());
            }
            out.push_str(&format!("__STR_{}__", strings.len()));
            strings.push(val);
            i = j;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    Ok((out, strings))
}

fn resolve_string_token(token: &str, strings: &[String]) -> Option<String> {
    let m = exec(r"^__STR_(\d+)__$", token.trim())?;
    let idx: usize = m[1].as_ref()?.parse().ok()?;
    strings.get(idx).cloned()
}

fn strip_trailing_punct(s: &str) -> String {
    replace1(r"[.,;:\s]+$", s, "").trim().to_string()
}

fn strip_leading_connectors(s: &str) -> String {
    let a = replace1(
        r"(?i)^(?:(?:and\s+)?on\s+top\s+of\s+(?:both\s+of\s+those|all\s+of\s+those|that)\s*,?\s*)",
        s,
        "",
    );
    replace1(r"(?i)^(?:(?:and\s+)?also\s*,?\s*)", &a, "").trim().to_string()
}

fn unwrap_outer_parens(s: &str) -> String {
    let mut cur = s.trim().to_string();
    while cur.starts_with('(') && cur.ends_with(')') {
        let chars: Vec<char> = cur.chars().collect();
        let mut depth = 0i32;
        let mut matches_end = true;
        for (i, c) in chars.iter().enumerate() {
            if *c == '(' {
                depth += 1;
            } else if *c == ')' {
                depth -= 1;
                if depth == 0 && i < chars.len() - 1 {
                    matches_end = false;
                    break;
                }
            }
        }
        if !matches_end || depth != 0 {
            break;
        }
        cur = chars[1..chars.len() - 1].iter().collect::<String>().trim().to_string();
    }
    cur
}

// ---------- Outcome and stop ----------

fn parse_reason_phrase(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    if test(r"\baccount\s+takeover\b", &lower) {
        return Some("ACCOUNT_TAKEOVER");
    }
    if test(r"\bmule\s+activity\b", &lower) {
        return Some("MULE_ACTIVITY");
    }
    if test(r"\bsocial\s+engineering\s+scam\b", &lower) {
        return Some("SOCIAL_ENGINEERING_SCAM");
    }
    if test(r"\bcard\s+testing\b", &lower) {
        return Some("CARD_TESTING");
    }
    if test(r"\bdormant\s+reactivation\b", &lower) {
        return Some("DORMANT_REACTIVATION");
    }
    if test(r"\bno\s+fraud\s+reason\b", &lower) {
        return Some("NONE");
    }
    None
}

fn parse_outcome_clause(text: &str) -> R<Outcome> {
    let lower = text.to_lowercase();
    let decision = if test(r"\bdecline\b", &lower) {
        "DECLINE"
    } else if test(r"\bhold\b", &lower) {
        "HOLD"
    } else if test(r"\bapprove\b", &lower) {
        "APPROVE"
    } else {
        return Err(format!("Missing decision in outcome: \"{text}\""));
    };
    let reason = parse_reason_phrase(text).ok_or_else(|| format!("Missing fraud reason in outcome: \"{text}\""))?;
    let freeze = test(r"\bfreeze\s+the\s+account\b", &lower);
    if freeze && decision != "DECLINE" {
        return Err(format!("Freeze is only valid on DECLINE rules: \"{text}\""));
    }
    Ok(Outcome { decision: decision.into(), reason: reason.into(), freeze })
}

fn extract_stop_flag(masked: &str) -> R<(String, bool)> {
    const STOP_TRUE: &str = r"(?i)(?:[.,;]\s*)?(?:(?:once|when|if)\s+(?:that|it|this)\s+matches\s*,?\s*)?(?:,?\s*(?:and\s+)?)?(?:don't|do\s+not)\s+check\s+(?:any\s+)?further\s+rules\.?\s*$";
    const STOP_FALSE: &str = r"(?i)(?:[.,;]\s*)?(?:(?:once|when|if)\s+(?:that|it|this)\s+matches\s*,?\s*)?(?:,?\s*(?:and\s+)?)?keep\s+checking\s+the\s+rest\.?\s*$";
    const INLINE_TRUE: &str = r"(?i)(?:,?\s*(?:and\s+)?)(?:don't|do\s+not)\s+check\s+(?:any\s+)?further\s+rules(?=\s*,?\s*(?:if|when)\b)";
    const INLINE_FALSE: &str = r"(?i)(?:,?\s*(?:and\s+)?)keep\s+checking\s+the\s+rest(?=\s*,?\s*(?:if|when)\b)";
    const SENT_TRUE: &str = r"(?i)(?:^|[.;]\s*)(?:(?:once|when|if)\s+(?:that|it|this)\s+matches\s*,?\s*)?(?:don't|do\s+not)\s+check\s+(?:any\s+)?further\s+rules\.?";
    const SENT_FALSE: &str = r"(?i)(?:^|[.;]\s*)(?:(?:once|when|if)\s+(?:that|it|this)\s+matches\s*,?\s*)?keep\s+checking\s+the\s+rest\.?";

    for (pat, stop) in [
        (STOP_TRUE, true),
        (STOP_FALSE, false),
        (INLINE_TRUE, true),
        (INLINE_FALSE, false),
        (SENT_TRUE, true),
        (SENT_FALSE, false),
    ] {
        if test(pat, masked) {
            return Ok((clean(&replace1(pat, masked, "")), stop));
        }
    }
    Err("Missing stop/continue directive in rule text".into())
}

fn strip_connective_tail(cond: &str) -> String {
    replace1(
        r"(?i)\s*[.;,]?\s*(?:and\s+)?(?:when|if|once|where)\s+(?:both|all|either|any|these|those|that|this|they|it|each)(?:\s+(?:two|three|four|five|\d+))?(?:\s+of\s+(?:them|these|those|that))?(?:\s+(?:hold|holds|are\s+true|is\s+true|apply|applies|match|matches|happen|happens|come\s+together|are\s+met|is\s+met|is\s+the\s+case))?\s*[.,;]?\s*$",
        cond,
        "",
    )
    .trim()
    .to_string()
}

fn split_condition_and_outcome(rest: &str) -> R<(String, Outcome)> {
    let trimmed = clean(rest);

    // Outcome first: "Decline it as ... when <COND>"
    if let Some(m) = exec(r"(?i)^((?:approve|hold|decline)\b[\s\S]*?)(?:\s+(?:when|if)\s+)([\s\S]+)$", &trimmed) {
        let head = m[1].clone().unwrap_or_default();
        if parse_reason_phrase(&head).is_some() {
            let outcome = parse_outcome_clause(&head)?;
            return Ok((strip_trailing_punct(m[2].as_deref().unwrap_or("")), outcome));
        }
    }

    // Condition first: "If <COND>, then decline it as ..."
    if let Some(m) = exec(
        r"(?i)^(?:(?:if|when)\s+)?([\s\S]+?)(?:[,.;]\s*(?:then\s+)?|\s+then\s+)((?:approve|hold|decline)\b(?:\s+it)?(?:\s+for\s+(?:the\s+)?analysts)?[\s\S]*)$",
        &trimmed,
    ) {
        let tail = m[2].clone().unwrap_or_default();
        if parse_reason_phrase(&tail).is_some() {
            let outcome = parse_outcome_clause(&tail)?;
            let cond = m[1].clone().unwrap_or_default();
            let cond = replace1(r"(?i)^(?:if|when)\s+", cond.trim(), "");
            let cond = strip_trailing_punct(&strip_connective_tail(cond.trim()));
            return Ok((cond, outcome));
        }
    }
    Err(format!("Could not separate condition and outcome in: \"{trimmed}\""))
}

// ---------- Literals ----------

const ENUM_PHRASES: &[(&str, &str)] = &[
    (r"(?i)^(?:sent\s+(?:by|over|via)\s+)?NPSB$", "NPSB"),
    (r"(?i)^(?:sent\s+(?:by|over|via)\s+)?BEFTN$", "BEFTN"),
    (r"(?i)^(?:sent\s+(?:by|over|via)\s+)?RTGS$", "RTGS"),
    (r"(?i)^(?:an?\s+)?INTERNAL(?:\s+transfer)?$", "INTERNAL"),
    (r"(?i)^ONLINE$", "ONLINE"),
    (r"(?i)^(?:POS|point\s+of\s+sale)$", "POS"),
    (r"(?i)^FRAUD$", "FRAUD"),
    (r"(?i)^(?:LEGIT|legitimate)$", "LEGIT"),
    (r"(?i)^STUDENT(?:\s+customers?)?$", "STUDENT"),
    (r"(?i)^SALARIED(?:\s+customers?)?$", "SALARIED"),
    (r"(?i)^BUSINESS(?:\s+customers?)?$", "BUSINESS"),
    (r"(?i)^ELDERLY(?:\s+customers?)?$", "ELDERLY"),
    (r"(?i)^(?:EXPAT_FAMILY|expat(?:\s+family)?(?:\s+customers?)?)$", "EXPAT_FAMILY"),
    (r"(?i)^GENERAL(?:\s+customers?)?$", "GENERAL"),
    (r"(?i)^(?:18-25|18\s+to\s+25)$", "18-25"),
    (r"(?i)^(?:26-35|26\s+to\s+35)$", "26-35"),
    (r"(?i)^(?:36-45|36\s+to\s+45)$", "36-45"),
    (r"(?i)^(?:46-59|46\s+to\s+59)$", "46-59"),
    (r"(?i)^(?:60\+|60\s+or\s+(?:more|older))$", "60+"),
    (r"(?i)^(?:an?\s+)?TRANSFER$", "TRANSFER"),
    (r"(?i)^(?:an?\s+)?MFS[_\s]CASHOUT$", "MFS_CASHOUT"),
    (r"(?i)^(?:an?\s+)?MFS\s+cash-?out$", "MFS_CASHOUT"),
    (r"(?i)^(?:an?\s+)?CARD[_\s]TXN$", "CARD_TXN"),
    (r"(?i)^(?:an?\s+)?card\s+payment$", "CARD_TXN"),
    (r"(?i)^(?:an?\s+)?BILL[_\s]PAY$", "BILL_PAY"),
    (r"(?i)^(?:an?\s+)?bill\s+payment$", "BILL_PAY"),
    (r"(?i)^(?:an?\s+)?LOGIN$", "LOGIN"),
    (r"(?i)^(?:an?\s+)?SIM[_\s]SWAP$", "SIM_SWAP"),
    (r"(?i)^(?:an?\s+)?SIM\s+swap$", "SIM_SWAP"),
    (r"(?i)^(?:an?\s+)?DEVICE[_\s]CHANGE$", "DEVICE_CHANGE"),
    (r"(?i)^(?:an?\s+)?device\s+change$", "DEVICE_CHANGE"),
    (r"(?i)^(?:an?\s+)?PASSWORD[_\s]RESET$", "PASSWORD_RESET"),
    (r"(?i)^(?:an?\s+)?password\s+reset$", "PASSWORD_RESET"),
    (r"(?i)^(?:an?\s+)?BENEFICIARY[_\s]ADD$", "BENEFICIARY_ADD"),
    (r"(?i)^(?:an?\s+)?beneficiary\s+add$", "BENEFICIARY_ADD"),
    (r"(?i)^(?:an?\s+)?SALARY[_\s]CREDIT$", "SALARY_CREDIT"),
    (r"(?i)^(?:an?\s+)?salary\s+credit$", "SALARY_CREDIT"),
    (r"(?i)^(?:an?\s+)?REMITTANCE[_\s]IN$", "REMITTANCE_IN"),
    (r"(?i)^(?:an?\s+)?incoming\s+remittance$", "REMITTANCE_IN"),
    (r"(?i)^(?:an?\s+)?ANALYST[_\s]VERDICT$", "ANALYST_VERDICT"),
    (r"(?i)^(?:an?\s+)?analyst\s+verdict$", "ANALYST_VERDICT"),
];

fn num_value(s: &str) -> R<Value> {
    if let Ok(i) = s.parse::<i64>() {
        return Ok(json!(i));
    }
    s.parse::<f64>().map(|f| json!(f)).map_err(|_| format!("bad number {s}"))
}

fn parse_literal(raw: &str, strings: &[String]) -> R<Value> {
    let s = clean(raw);
    let s = replace1(r"(?i)\s+(?:Taka|BDT|minutes?|mins?|days?|times?|hours?|%|percent)\s*$", &s, "");
    let s = s.trim();

    if let Some(m) = exec(r"(?i)^the\s+number\s+(-?\d+)$", s) {
        return num_value(m[1].as_deref().unwrap_or(""));
    }
    if let Some(m) = exec(r"(?i)^the\s+string\s+(__STR_\d+__)$", s) {
        if let Some(v) = resolve_string_token(m[1].as_deref().unwrap_or(""), strings) {
            return Ok(Value::String(v));
        }
    }
    if let Some(m) = exec(r"(?i)^the\s+boolean\s+(true|false)$", s) {
        return Ok(Value::Bool(m[1].as_deref().unwrap_or("").eq_ignore_ascii_case("true")));
    }
    if let Some(v) = resolve_string_token(s, strings) {
        return Ok(Value::String(v));
    }
    if test(r"(?i)^true$", s) {
        return Ok(Value::Bool(true));
    }
    if test(r"(?i)^false$", s) {
        return Ok(Value::Bool(false));
    }
    if test(r"(?i)^null$", s) {
        return Ok(Value::Null);
    }
    if test(r"^-?\d+$", s) {
        return num_value(s);
    }
    for (pat, val) in ENUM_PHRASES {
        if test(pat, s) {
            return Ok(Value::String((*val).into()));
        }
    }
    Err(format!("Could not parse literal value: \"{raw}\""))
}

fn parse_list_literals(raw: &str, strings: &[String]) -> R<Value> {
    let trimmed = replace1(r"(?i)^(?:these\s*:?|the\s+following\s*:?)\s*", &clean(raw), "");
    let trimmed = trimmed.trim();
    if test(
        r"(?i)^(?:an?\s+)?empty\s+list(?:\s+of\s+values)?(?:\s*,?\s*which\s+is\s+(?:never|always)\s+(?:true|false))?$",
        trimmed,
    ) || test(r"(?i)^nothing$", trimmed)
    {
        return Ok(Value::Array(vec![]));
    }
    let mut out = Vec::new();
    for p in split(r"(?i)\s*(?:,\s*(?:or|and)\s+|,\s+|\s+or\s+|\s+and\s+)\s*", trimmed) {
        let p = p.trim();
        if !p.is_empty() {
            out.push(parse_literal(p, strings)?);
        }
    }
    Ok(Value::Array(out))
}

fn looks_like_literal_item(token: &str, strings: &[String]) -> bool {
    parse_literal(token, strings).is_ok()
}

// ---------- Keyword mapping ----------

fn extract_minutes_window(text: &str) -> Option<i64> {
    if let Some(m) = exec(
        r"(?i)(?:(?:in|over|during|within)\s+the\s+(?:last\s+|past\s+)?)?(\d+)\s+minutes?(?:\s+before\s+(?:this|the)\s+(?:one|event))?",
        text,
    ) {
        return m[1].as_deref()?.parse().ok();
    }
    if let Some(m) = exec(r"(?i)(?:last|past)\s+(\d+)\s+minutes?", text) {
        return m[1].as_deref()?.parse().ok();
    }
    None
}

fn unknown(name: String) -> R<String> {
    Ok(format!("__unknown__.{name}"))
}

fn map_subject_to_keyword(subject_raw: &str) -> R<String> {
    let s = clean(subject_raw);
    let lower = s.to_lowercase();
    let l = lower.as_str();

    if is_known_non_event_fact(&s) {
        return Ok(s);
    }
    if s.contains(':') {
        return Err(format!("Subject looks like a mis-split group: \"{s}\""));
    }

    let win = extract_minutes_window(l);
    let exclusive = test(
        r"(?i)\b(?:not\s+(?:counting|including)|without\s+(?:counting|including)|excluding|leaving\s+out|does\s+not\s+count|doesn't\s+count|is\s+not\s+counted|isn't\s+counted|not\s+itself\s+counted|other\s+than\s+(?:this|the\s+current))\b",
        l,
    );
    let inclusive = !exclusive
        && test(
            r"(?i)\b(?:including\s+(?:this|the\s+current|it)|counting\s+(?:this|the\s+current|it)|(?:this|the\s+current)\s+(?:one|event|transfer|payment|transaction|cash-?out)\s+(?:is\s+)?(?:also\s+)?(?:included|counted|counts|too|as\s+well)|(?:also|too)\s+count|also\s+counts|counted\s+too|also\s+counted|included\s+too|inclusive|this\s+one\s+included|plus\s+this)\b",
            l,
        );

    // Minutes since ...
    if test(r"(?i)\b(?:minutes?|mins?)\b[\s\S]*\bsince\b", l) || test(r"(?i)\b(?:how\s+long|minutes?\s+ago)\b", l) {
        if test(r"(?i)\bbeneficiary\b", l) {
            return Ok("counterparty.mins_since_beneficiary_add".into());
        }
        if test(r"(?i)\bsim\s+swap\b", l) {
            return Ok("f.mins_since_sim_swap".into());
        }
        if test(r"(?i)\bdevice\s+change\b", l) {
            return Ok("f.mins_since_device_change".into());
        }
        if test(r"(?i)\bpassword\s+reset\b", l) {
            return Ok("f.mins_since_reset".into());
        }
        if test(r"(?i)\bfailed\s+log\s*in\b|\bfail(?:ed)?\b[\s\S]*\blog\s*in\b", l) {
            return Ok("f.mins_since_fail".into());
        }
        if test(r"(?i)\blog\s*in\b", l) {
            return Ok("f.mins_since_login".into());
        }
        if test(r"(?i)\boutgoing\s+payment\b|\btransfers?,\s*mfs\b", l) {
            return Ok("f.mins_since_out".into());
        }
    }

    let latest = r"(?i)\b(?:latest|last|most\s+recent|previous|earlier)\b";
    if test(r"(?i)\bmemo\b", l) && test(latest, l) {
        if test(r"(?i)\bmfs\b|\boutgoing\b", l) {
            return Ok("f.last_out_memo".into());
        }
        return Ok("f.last_memo".into());
    }
    if test(r"(?i)\b(?:reset\s+method|how\s+the\s+password\s+was\s+reset|method)\b", l) && test(latest, l) {
        return Ok("f.last_reset_method".into());
    }
    if test(r"(?i)\bnew\s+device\b", l) && test(r"(?i)\bdevice\s+change\b", l) && test(latest, l) {
        return Ok("f.new_device".into());
    }

    if let Some(w) = win {
        if test(r"(?i)\b(?:different|distinct|unique)\b", l) {
            if test(r"(?i)\bagent", l) && test(r"(?i)\bmfs\b", l) {
                return if w == 90 { Ok("f.agents_90m".into()) } else { unknown(format!("agents_{w}m")) };
            }
            if test(r"(?i)\b(?:customers?|people|users?)\b", l) && test(r"(?i)\bdevice\b", l) {
                return if w == 60 { Ok("f.dev_people_60m".into()) } else { unknown(format!("dev_people_{w}m")) };
            }
            if test(r"(?i)\bdevices?\b", l) && test(r"(?i)\bcustomer\b", l) {
                return if w == 60 { Ok("f.devices_60m".into()) } else { unknown(format!("devices_{w}m")) };
            }
            if test(r"(?i)\b(?:accounts?|senders?|payers?)\b", l) && test(r"(?i)\b(?:payee|counterparty)\b", l) {
                return match w {
                    15 => Ok("f.senders_15m".into()),
                    30 => Ok("f.cp_senders_30m".into()),
                    60 => {
                        if inclusive {
                            Ok("f.senders_to_cp_60m".into())
                        } else if exclusive {
                            Ok("f.payers_60m".into())
                        } else if test(r"(?i)\bpayers?\b", l) {
                            Ok("f.payers_60m".into())
                        } else {
                            Ok("f.senders_to_cp_60m".into())
                        }
                    }
                    _ => unknown(format!("cp_senders_{w}m")),
                };
            }
        }

        if test(r"(?i)\b(?:largest|maximum|max|highest|biggest)\b", l) {
            if test(r"(?i)\bcard\b", l) {
                return match w {
                    120 => Ok("f.card_max_120m".into()),
                    30 => Ok("f.card_max_30m".into()),
                    _ => unknown(format!("card_max_{w}m")),
                };
            }
            if test(r"(?i)\bmfs\b|\bcash-?outs?\b", l) {
                return if w == 45 { Ok("f.cash_max_45m".into()) } else { unknown(format!("cash_max_{w}m")) };
            }
            if test(r"(?i)\btransfers?\b", l) {
                return if w == 60 { Ok("f.tr_max_60m".into()) } else { unknown(format!("tr_max_{w}m")) };
            }
        }

        if test(r"(?i)\b(?:sum|total)\b", l) {
            if test(r"(?i)\btransfers?\s+or\s+logins?\b|\blogins?\s+or\s+transfers?\b", l) {
                return if w == 60 { Ok("f.cust_amt_60m".into()) } else { unknown(format!("cust_amt_{w}m")) };
            }
            if test(r"(?i)\bnew\s+payees?\b|\bnever\s+paid\s+before\b|\bfirst_seen\b", l) {
                return if w == 90 { Ok("f.out_new_sum_90m".into()) } else { unknown(format!("out_new_sum_{w}m")) };
            }
            if test(r"(?i)\boutgoing\s+payments?\b|\btransfers?,\s*mfs", l) {
                if w == 30 && inclusive {
                    return Ok("f.out_sum_30m_inc".into());
                }
                if [15, 30, 60, 90].contains(&w) {
                    return Ok(format!("f.out_sum_{w}m"));
                }
                return unknown(format!("out_sum_{w}m"));
            }
        }

        if test(
            r"(?i)\boutgoing\s+payments?\b|\btransfers?,\s*mfs\s+cash-?outs?,\s*card\s+payments?\s+or\s+bill\s+payments?\b",
            l,
        ) {
            if w == 60 {
                return Ok("f.out_cnt_60m".into());
            }
            if [10, 15, 20, 25, 30].contains(&w) {
                return Ok(format!("f.out_count_{w}m"));
            }
            return unknown(format!("out_count_{w}m"));
        }

        if test(r"(?i)\bbill\s+payments?\b", l) {
            return if w == 20 { Ok("f.bills_20m".into()) } else { unknown(format!("bills_{w}m")) };
        }

        if test(r"(?i)\bcard\s+payments?\b", l) {
            if test(r"(?i)\b(?:100|at\s+most\s+100|small)\b", l) {
                return if w == 10 { Ok("f.small_card_10m".into()) } else { unknown(format!("small_card_{w}m")) };
            }
            return match w {
                5 => Ok("f.card_cnt_5m".into()),
                10 => Ok("f.card_count_10m".into()),
                15 => Ok("f.card_txn_15m".into()),
                30 => Ok("f.card_30m".into()),
                _ => unknown(format!("card_{w}m")),
            };
        }

        if test(r"(?i)\bmfs\s+cash-?outs?\b|\bcash-?outs?\b", l) {
            if test(r"(?i)\bdevice\b", l) && test(r"(?i)\b10000\b", l) {
                return if w == 60 { Ok("f.dev_big_60m".into()) } else { unknown(format!("dev_big_{w}m")) };
            }
            if test(r"(?i)\bcustomer\b", l) {
                return if w == 60 { Ok("f.cash_count_60m".into()) } else { unknown(format!("cash_count_{w}m")) };
            }
            if test(r"(?i)\baccount\b", l) {
                return if w == 10 { Ok("f.cashouts_10m".into()) } else { unknown(format!("cashouts_{w}m")) };
            }
        }

        if test(r"(?i)\bdevice\b", l) && test(r"(?i)\b10000\b", l) && test(r"(?i)\btransfers?\b", l) {
            return if w == 60 { Ok("f.dev_big_60m".into()) } else { unknown(format!("dev_big_{w}m")) };
        }

        if test(
            r"(?i)\bfail(?:ed)?\b[\s\S]*\blog\s*ins?\b|\bfailed\s+to\s+log\s*in\b|\blog\s*ins?\b[\s\S]*\bfail(?:ed|s|ing)?\b|\bevent\.success\b[\s\S]*\bfalse\b",
            l,
        ) {
            if test(r"(?i)\b(?:same\s+)?device\b", l) {
                return if w == 30 { Ok("f.dev_fail_30m".into()) } else { unknown(format!("dev_fail_{w}m")) };
            }
            if w == 25 {
                return Ok("f.failed_25m".into());
            }
            if [20, 30, 45, 60].contains(&w) {
                return Ok(format!("f.failed_logins_{w}m"));
            }
            return unknown(format!("failed_logins_{w}m"));
        }

        return unknown(format!("win_{w}m"));
    }

    // Built-in facts
    if test(r"(?i)\bconfirmed\b[\s\S]*\bfraud(?:ster)?\b|\bfraud(?:ster)?\b[\s\S]*\bconfirmed\b", l) {
        return Ok("counterparty.confirmed_fraud".into());
    }
    if test(r"(?i)\baccount\b[\s\S]*\b(?:open(?:ed)?|old)\b|\baccount\s+age\b", l) && !test(r"(?i)\bbalance\b", l) {
        return Ok("event.customer.account_age_days".into());
    }
    if test(r"(?i)\bmerchant\b[\s\S]*\bcategory\b|\bwhat\s+the\s+merchant\s+sells\b", l) {
        return Ok("event.merchant.category".into());
    }
    if test(r"(?i)\bmerchant\b[\s\S]*\bcountry\b", l) {
        return Ok("event.merchant.country".into());
    }
    if test(r"(?i)\bbiller\b|\bkind\s+of\s+bill\b|\bbill\s+category\b", l) {
        return Ok("event.biller_category".into());
    }
    if test(r"(?i)\brail\b", l) {
        return Ok("event.rail".into());
    }
    if test(r"(?i)\bage\s+band\b|\bage\s+group\b", l) {
        return Ok("event.customer.age_band".into());
    }
    if test(r"(?i)\bsegment\b", l) {
        return Ok("event.customer.segment".into());
    }
    if test(r"(?i)\bavailable\s+balance\b|\baccount(?:'s)?\s+balance\b|\bcould\s+still\s+spend\b|\bbalance\s+just\s+before\b", l) {
        return Ok("account.balance".into());
    }
    if test(
        r"(?i)\bhour\b[\s\S]*\b(?:dhaka|clock|event\s+happened|local)\b|\bdhaka\s+hour\b|\bthe\s+hour\s+of\s+(?:the\s+|this\s+)?(?:event|transaction|payment|transfer)\b",
        l,
    ) {
        return Ok("txn.hour".into());
    }
    if test(r"(?i)^(?:the\s+|that\s+|this\s+)?hour\b", l) || test(r"(?i)\bhour\s+(?:of\s+(?:the\s+)?day|on\s+(?:a|the)\s+(?:dhaka\s+)?clock)\b", l) {
        return Ok("txn.hour".into());
    }
    if test(
        r"(?i)\b(?:whether\s+)?(?:the\s+)?(?:geo|city|district|location)\b[\s\S]*\b(?:is|equals|matches)\b[\s\S]*\bhome\b|\bmatches?\s+(?:the\s+)?(?:customer(?:'s)?\s+)?home\b|\bin\s+(?:their|the\s+customer(?:'s)?)\s+home\b",
        l,
    ) {
        return Ok("txn.geo_is_home".into());
    }
    if test(r"(?i)\b(?:percentage|percent|%)\s+of\b[\s\S]*\bmonthly\s+avg|\bpercentage\s+of\b[\s\S]*\baverage\s+monthly", l) {
        return Ok("txn.amount_pct_of_monthly_avg".into());
    }
    if test(r"(?i)\b(?:whether\s+(?:the\s+)?)?payee\s+is\s+new\b|\bnever\s+paid\s+(?:this\s+payee\s+)?before\b", l) {
        return Ok("counterparty.is_new".into());
    }
    if test(r"(?i)\b(?:how\s+many\s+days\s+ago|days\s+ago|days\s+since)\b[\s\S]*\bfirst\s+paid\b", l) {
        return Ok("counterparty.first_seen_days".into());
    }
    if test(r"(?i)\bminutes\b[\s\S]*\badded\b[\s\S]*\bbeneficiary\b", l) {
        return Ok("counterparty.mins_since_beneficiary_add".into());
    }

    // Event fields
    let table: &[(&str, &str)] = &[
        (r"(?i)\baverage\s+monthly\s+outgoing\b|\bavg\s+monthly\s+out\b", "event.customer.avg_monthly_out"),
        (r"(?i)\baccount\s+age\b|\bdays\s+since\s+(?:the\s+)?account\s+was\s+opened\b", "event.customer.account_age_days"),
        (r"(?i)\blast\s+active\b|\bdays\s+since\s+(?:the\s+)?customer\s+was\s+last\s+active\b", "event.customer.last_active_days"),
        (
            r"(?i)\bcustomer(?:'s)?\s+(?:usual\s+)?(?:home\s+city|home\s+district|home\s+geo|usual\s+city|usual\s+district)\b",
            "event.customer.home_geo",
        ),
        (r"(?i)\bcustomer(?:'s)?\s+segment\b", "event.customer.segment"),
        (r"(?i)\bcustomer(?:'s)?\s+age\s+band\b|\bage\s+band\b", "event.customer.age_band"),
        (r"(?i)\bcustomer(?:'s)?\s+id\b", "event.customer.id"),
        (r"(?i)\b(?:date\s+(?:this\s+customer\s+)?first\s+paid|first\s+seen\s+date)\b", "event.counterparty.first_seen"),
        (r"(?i)\b(?:payee(?:'s)?|counterparty(?:'s)?)\s+account(?:\s+id)?\b", "event.counterparty.account_id"),
        (r"(?i)\b(?:payee(?:'s)?|counterparty(?:'s)?)\s+bank\b", "event.counterparty.bank"),
        (r"(?i)\b(?:payee(?:'s)?|counterparty(?:'s)?)\s+name\b", "event.counterparty.name"),
        (
            r"(?i)\b(?:saved\s+payee(?:'s)?|beneficiary(?:'s)?)\s+account(?:\s+id)?\b|\baccount\s+saved\s+as\s+a\s+payee\b",
            "event.beneficiary.account_id",
        ),
        (r"(?i)\b(?:saved\s+payee(?:'s)?|beneficiary(?:'s)?)\s+bank\b", "event.beneficiary.bank"),
        (r"(?i)\b(?:saved\s+payee(?:'s)?|beneficiary(?:'s)?)\s+name\b", "event.beneficiary.name"),
        (r"(?i)\bmerchant(?:'s)?\s+category\b|\bwhat\s+the\s+merchant\s+sells\b", "event.merchant.category"),
        (r"(?i)\bmerchant(?:'s)?\s+country\b", "event.merchant.country"),
        (r"(?i)\bmerchant(?:'s)?(?:\s+id)?\b", "event.merchant.id"),
        (r"(?i)\bold\s+device\b|\bdevice\s+before\s+the\s+change\b", "event.old_device_id"),
        (r"(?i)\bnew\s+device\b|\bdevice\s+after\s+the\s+change\b", "event.new_device_id"),
        (r"(?i)\bdevice(?:\s+used|\s+id)?\b", "event.device_id"),
        (r"(?i)\bevent\s+type\b|\btype\s+of\s+(?:the\s+)?event\b", "event.type"),
        (r"(?i)\b(?:transaction\s+)?amount\b", "event.amount"),
        (r"(?i)\b(?:transfer\s+)?rail\b", "event.rail"),
        (r"(?i)\bmemo\b|\bfree\s+text\b", "event.memo"),
        (r"(?i)\b(?:mfs\s+)?agent(?:\s+id)?\b", "event.agent_id"),
        (r"(?i)\bcard(?:\s+used|\s+id)?\b", "event.card_id"),
        (r"(?i)\bentry\s+mode\b|\bhow\s+the\s+card\s+was\s+used\b", "event.entry_mode"),
        (r"(?i)\bbiller\s+category\b|\bwhat\s+kind\s+of\s+bill\b", "event.biller_category"),
        (
            r"(?i)\bsource\s+country\b|\bremittance\b[\s\S]*\b(?:came|comes|come|sent)\b|\bremittance\b[\s\S]*\bcountry\b|\bcountry\b[\s\S]*\bremittance\b",
            "event.source_country",
        ),
        (r"(?i)\b(?:who\s+paid\s+the\s+salary|salary\s+source|source)\b", "event.source"),
        (r"(?i)\bwhether\s+the\s+login\s+worked\b|\blogin\s+success\b", "event.success"),
        (r"(?i)\b(?:password\s+)?reset\s+method\b|\bhow\s+the\s+password\s+was\s+reset\b", "event.method"),
        (
            r"(?i)\b(?:where\s+(?:this|the)\s+(?:event|transfer|payment|cash-?out|login)\s+(?:was|is)\s+made|city|district|geo|location|place)\b",
            "event.geo",
        ),
        (r"(?i)\baccount(?:\s+id)?\b", "event.account_id"),
        (r"(?i)\bref(?:erenced)?\s+seq\b|\bseq\s+of\s+the\s+earlier\s+event\b", "event.ref_seq"),
        (r"(?i)\bverdict\b", "event.verdict"),
    ];
    for (pat, kw) in table {
        if test(pat, l) {
            return Ok((*kw).into());
        }
    }
    // Unknown fact (Rule Language §1.2, §1.6 item 5): compiles, and evaluates as missing.
    let slug: String = l
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("_");
    unknown(if slug.is_empty() { "unknown".into() } else { slug })
}

// ---------- Leaf parsing ----------

fn dir_op(dir: &str) -> &'static str {
    match clean(&dir.to_lowercase()).as_str() {
        "or more" | "at least" => "gte",
        "or less" | "no more than" | "at most" => "lte",
        "more than" | "greater than" => "gt",
        _ => "lt",
    }
}

fn leaf(fact: impl Into<String>, op: &str, value: Value) -> Cond {
    Cond::Leaf { fact: fact.into(), op: op.into(), value }
}

fn g(m: &[Option<String>], i: usize) -> Option<&str> {
    m.get(i).and_then(|x| x.as_deref())
}

fn parse_leaf(raw: &str, strings: &[String]) -> R<Cond> {
    let clause = unwrap_outer_parens(&strip_leading_connectors(&clean(raw)));
    let c = clause.as_str();

    // 1. missing
    if let Some(m) = exec(
        r"(?i)^([\s\S]+?)\s+(?:is\s+missing\s+or\s+null|is\s+null\s+or\s+missing|is\s+missing|is\s+absent\s+or\s+null)$",
        c,
    ) {
        return Ok(leaf(map_subject_to_keyword(g(&m, 1).unwrap_or(""))?, "is_missing", Value::Bool(true)));
    }
    // 2. contains any
    if let Some(m) = exec(
        r"(?i)^([\s\S]+?)\s+contains\s+any(?:\s+of\s+(?:these|the\s+following))?(?:\s*,?\s*ignoring\s+case)?\s*:?\s*([\s\S]+)$",
        c,
    ) {
        let fact = map_subject_to_keyword(g(&m, 1).unwrap_or(""))?;
        return Ok(leaf(fact, "contains_any", parse_list_literals(g(&m, 2).unwrap_or(""), strings)?));
    }
    // 3. in / not_in
    if let Some(m) = exec(
        r"(?i)^([\s\S]+?)\s+(?:(?:is|are|was|were)\s+)?(?:one\s+of(?:\s+(?:these|the\s+following))?|in\s+(?:these|the\s+following)|in\s*:)\s*:?\s*([\s\S]+)$",
        c,
    ) {
        let fact = map_subject_to_keyword(g(&m, 1).unwrap_or(""))?;
        return Ok(leaf(fact, "in", parse_list_literals(g(&m, 2).unwrap_or(""), strings)?));
    }
    if let Some(m) = exec(
        r"(?i)^([\s\S]+?)\s+(?:(?:is|are|was|were)\s+)?(?:none\s+of|not\s+one\s+of)(?:\s+(?:these|the\s+following))?\s*:?\s*([\s\S]+)$",
        c,
    ) {
        let fact = map_subject_to_keyword(g(&m, 1).unwrap_or(""))?;
        return Ok(leaf(fact, "not_in", parse_list_literals(g(&m, 2).unwrap_or(""), strings)?));
    }
    // 4. new payee
    if test(
        r"(?i)^(?:it(?:'s|\s+is)|this\s+(?:event\s+)?is)\s+(?:a\s+)?transfer\s+to\s+a\s+payee\s+(?:they|this\s+customer|the\s+customer)\s+(?:have|has)\s+never\s+paid\s+before$",
        c,
    ) || test(
        r"(?i)^(?:(?:the\s+)?payee\s+is\s+(?:new|one\s+(?:they|this\s+customer|the\s+customer)\s+(?:have|has)\s+never\s+paid\s+before)|(?:the\s+customer\s+has\s+never\s+paid\s+this\s+payee\s+before)|(?:it(?:'s|\s+is)|this\s+(?:event\s+)?is)\s+(?:a\s+)?transfer\s+to\s+a\s+new\s+payee)$",
        c,
    ) {
        return Ok(leaf("counterparty.is_new", "eq", Value::Bool(true)));
    }
    // 4b. percent of monthly average
    if let Some(m) = exec(
        r"(?i)^(?:the\s+)?(?:transaction\s+)?amount\s+(?:is|was)\s+(?:(at\s+least|no\s+more\s+than|at\s+most|more\s+than|greater\s+than|less\s+than|fewer\s+than)\s+(-?\d+)\s*(?:%|percent)|(-?\d+)\s*(?:%|percent)(?:\s+(or\s+more|or\s+less))?)\s+of\s+(?:the\s+customer(?:'s)?|their)\s+(?:average|avg)\s+monthly\s+outgoing(?:\s+amount)?(?:\s+(or\s+more|or\s+less))?$",
        c,
    ) {
        let dir = g(&m, 1).or(g(&m, 4)).or(g(&m, 5));
        if let Some(dir) = dir {
            let num = num_value(g(&m, 2).or(g(&m, 3)).unwrap_or("0"))?;
            return Ok(leaf("txn.amount_pct_of_monthly_avg", dir_op(dir), num));
        }
    }
    // 4c. days ago
    if let Some(m) = exec(
        r"(?i)^([\s\S]+?)\s+(-?\d+)\s+days?\s+ago\s+(or\s+less|or\s+more)|^([\s\S]+?)\s+(at\s+least|no\s+more\s+than|at\s+most|more\s+than|less\s+than)\s+(-?\d+)\s+days?\s+ago$",
        c,
    ) {
        let subj = g(&m, 1).or(g(&m, 4)).unwrap_or("");
        let num = num_value(g(&m, 2).or(g(&m, 6)).unwrap_or("0"))?;
        let op = dir_op(g(&m, 3).or(g(&m, 5)).unwrap_or(""));
        let fact = if test(r"(?i)\baccount\b[\s\S]*\bopened\b", subj) {
            "event.customer.account_age_days"
        } else if test(r"(?i)\blast\s+active\b", subj) {
            "event.customer.last_active_days"
        } else if test(r"(?i)\bfirst\s+paid\b", subj) {
            "counterparty.first_seen_days"
        } else {
            ""
        };
        if !fact.is_empty() {
            return Ok(leaf(fact, op, num));
        }
    }
    // 5. confirmed fraudster
    if test(r"(?i)\bconfirmed\b", c)
        && test(r"(?i)\bfraud(?:ster)?s?\b", c)
        && !test(r"(?i)\b(?:is|equals|is\s+equal\s+to|is\s+not)\s+(?:true|false|null|the\s+(?:number|string|boolean)\b|__STR_)", c)
        && !test(r"(?i)\bmissing\b", c)
    {
        let negated = test(r"(?i)\b(?:not|never|hasn't|has\s+not|isn't|is\s+not)\b", c);
        return Ok(leaf("counterparty.confirmed_fraud", "eq", Value::Bool(!negated)));
    }
    // 5b. rail
    if let Some(m) = exec(
        r"(?i)^(?:the\s+)?(?:transfer|payment|money|it)?\s*(?:is|was|goes|went|is\s+being)?\s*(?:sent|made|going)?\s*(?:by|over|via|through|on|using)\s+(?:the\s+)?(NPSB|BEFTN|RTGS|INTERNAL)(?:\s+rail)?$",
        c,
    ) {
        return Ok(leaf("event.rail", "eq", Value::String(g(&m, 1).unwrap_or("").to_uppercase())));
    }
    // 5c. age band
    if let Some(m) = exec(
        r"(?i)^(?:(?:the\s+)?customers?\s+(?:is|are)\s+)?(?:in\s+the\s+|aged\s+)?(18-25|26-35|36-45|46-59|60\+)(?:\s+age\s+(?:band|group|bracket))?$",
        c,
    ) {
        if test(r"(?i)\b(?:age|aged)\b", c) {
            return Ok(leaf("event.customer.age_band", "eq", Value::String(g(&m, 1).unwrap_or("").into())));
        }
    }
    // 5d. password reset method
    if let Some(m) = exec(
        r"(?i)^([\s\S]*\bpassword\b[\s\S]*\breset\b[\s\S]*?)\s+(?:was|is)\s+(?:done|made|performed|carried\s+out)?\s*(?:by|via|through|using|with)\s+(?:the\s+method\s+)?(__STR_\d+__)$",
        c,
    ) {
        if let Some(val) = resolve_string_token(g(&m, 2).unwrap_or(""), strings) {
            let latest = test(r"(?i)\b(?:latest|last|most\s+recent|previous|earlier)\b", g(&m, 1).unwrap_or(""));
            let fact = if latest { "f.last_reset_method" } else { "event.method" };
            return Ok(leaf(fact, "eq", Value::String(val)));
        }
    }
    // 6. minutes ago
    if let Some(m) = exec(
        r"(?i)^([\s\S]+?)\s+(-?\d+)\s+minutes?\s+ago\s+(or\s+less|or\s+more)|^([\s\S]+?)\s+(at\s+least|no\s+more\s+than|at\s+most|more\s+than|less\s+than)\s+(-?\d+)\s+minutes?\s+ago$",
        c,
    ) {
        let subj = g(&m, 1).or(g(&m, 4)).unwrap_or("");
        let num = num_value(g(&m, 2).or(g(&m, 6)).unwrap_or("0"))?;
        let op = dir_op(g(&m, 3).or(g(&m, 5)).unwrap_or(""));
        let fact = if test(r"(?i)\bsim\b[\s\S]*\bswap", subj) {
            "f.mins_since_sim_swap"
        } else if test(r"(?i)\bpassword\b[\s\S]*\breset", subj) {
            "f.mins_since_reset"
        } else if test(r"(?i)\bdevice\b[\s\S]*\bchang", subj) {
            "f.mins_since_device_change"
        } else if test(r"(?i)\bfail", subj) && test(r"(?i)\blog", subj) {
            "f.mins_since_fail"
        } else if test(r"(?i)\blog", subj) {
            "f.mins_since_login"
        } else if test(r"(?i)\boutgoing\b", subj) {
            "f.mins_since_out"
        } else if test(r"(?i)\bbeneficiary\b", subj) {
            "counterparty.mins_since_beneficiary_add"
        } else {
            ""
        };
        if !fact.is_empty() {
            return Ok(leaf(fact, op, num));
        }
    }
    // 7. aged
    if let Some(m) = exec(
        r"(?i)^(?:(?:the\s+)?customers?\s+(?:is|are)\s+)?aged\s+(18-25|26-35|36-45|46-59|60\+|60\s+or\s+more|60\s+or\s+older)$",
        c,
    ) {
        let v = g(&m, 1).unwrap_or("");
        let v = if v.starts_with("60") { "60+" } else { v };
        return Ok(leaf("event.customer.age_band", "eq", Value::String(v.into())));
    }
    // 8. numeric bound at end
    if let Some(m) = exec(
        r"(?i)^([\s\S]+?)\s+(?:(?:is|was|has)\s+)?(?:(at\s+least|no\s+more\s+than|at\s+most|more\s+than|greater\s+than|less\s+than|fewer\s+than)\s+(-?\d+)|(-?\d+)(?:\s+(?:Taka|BDT|minutes?|mins?|days?|times?|hours?|%|percent))?\s+(or\s+more|or\s+less))(?:\s+(?:Taka|BDT|minutes?|mins?|days?|times?|hours?|%|percent))?$",
        c,
    ) {
        let num = num_value(g(&m, 3).or(g(&m, 4)).unwrap_or("0"))?;
        let op = dir_op(g(&m, 2).or(g(&m, 5)).unwrap_or(""));
        return Ok(leaf(map_subject_to_keyword(g(&m, 1).unwrap_or(""))?, op, num));
    }
    // 9. embedded bound with window
    if let Some(m) = exec(
        r"(?i)^([\s\S]+?)\s+(?:(at\s+least|no\s+more\s+than|at\s+most|more\s+than|less\s+than)\s+(-?\d+)|(-?\d+)\s+(or\s+more|or\s+less))(?:\s+(?:times?|Taka|BDT))?(\s+[\s\S]*?\bin\s+the\s+(?:last\s+|past\s+)?\d+\s+minutes?[\s\S]*)$",
        c,
    ) {
        let num = num_value(g(&m, 3).or(g(&m, 4)).unwrap_or("0"))?;
        let op = dir_op(g(&m, 2).or(g(&m, 5)).unwrap_or(""));
        let desc = format!("{} {}", g(&m, 1).unwrap_or(""), g(&m, 6).unwrap_or(""));
        return Ok(leaf(map_subject_to_keyword(&desc)?, op, num));
    }
    // 10. segment
    if let Some(m) = exec(
        r"(?i)^(?:(?:it(?:'s|\s+is)|this\s+is)\s+an?\s+|(?:the\s+)?customers?\s+(?:is|are)\s+(?:an?\s+)?)?(student|salaried|business|elderly|expat\s+family|general)\s+customers?$|^(?:the\s+)?customer\s+is\s+(?:an?\s+)?(student|salaried|business|elderly|expat\s+family|general)$",
        c,
    ) {
        let seg = g(&m, 1).or(g(&m, 2)).unwrap_or("").to_uppercase();
        let seg = replace1(r"\s+", &seg, "_");
        return Ok(leaf("event.customer.segment", "eq", Value::String(seg)));
    }
    // 11. event type
    if let Some(m) = exec(
        r"(?i)^(?:it(?:'s|\s+is)|this(?:\s+event)?\s+is)\s+(?:an?\s+)?(transfer|mfs\s+cash-?out|card\s+payment|bill\s+payment|login|sim\s+swap|device\s+change|password\s+reset|beneficiary\s+add|salary\s+credit|incoming\s+remittance|analyst\s+verdict)$",
        c,
    ) {
        return Ok(leaf("event.type", "eq", parse_literal(g(&m, 1).unwrap_or(""), strings)?));
    }
    // 12. rail shorthand
    if let Some(m) = exec(r"(?i)^(?:it(?:'s|\s+is)\s+)?(?:sent\s+(?:by|over|via)\s+|on\s+(?:the\s+)?)(NPSB|BEFTN|RTGS|INTERNAL)(?:\s+rail)?$", c) {
        return Ok(leaf("event.rail", "eq", Value::String(g(&m, 1).unwrap_or("").to_uppercase())));
    }
    if test(r"(?i)^(?:it(?:'s|\s+is)|this\s+is)\s+an?\s+internal\s+transfer$", c) {
        return Ok(leaf("event.rail", "eq", Value::String("INTERNAL".into())));
    }
    // 13. small shorthands
    if test(r"(?i)^(?:the\s+)?login\s+(?:worked|succeeded)$", c) {
        return Ok(leaf("event.success", "eq", Value::Bool(true)));
    }
    if test(r"(?i)^(?:the\s+)?login\s+failed$", c) {
        return Ok(leaf("event.success", "eq", Value::Bool(false)));
    }
    if test(
        r"(?i)^(?:(?:the\s+)?(?:event|transaction|login|transfer)\s+(?:was\s+)?(?:(?:made|happened|done|occurring)\s+)?)?(?:in|from|at)\s+(?:the\s+customer(?:'s)?|their)\s+home\s+(?:city|district|geo|location)$",
        c,
    ) {
        return Ok(leaf("txn.geo_is_home", "eq", Value::Bool(true)));
    }
    if test(r"(?i)^(?:the\s+)?card(?:\s+payment)?\s+(?:was\s+(?:used|made)\s+)?online$", c) {
        return Ok(leaf("event.entry_mode", "eq", Value::String("ONLINE".into())));
    }
    if test(r"(?i)^(?:the\s+)?card(?:\s+payment)?\s+(?:was\s+(?:used|made)\s+)?(?:at\s+(?:a\s+)?)?(?:point\s+of\s+sale|POS)$", c) {
        return Ok(leaf("event.entry_mode", "eq", Value::String("POS".into())));
    }
    // 14. eq / neq
    if let Some(m) = exec(
        r"(?i)^([\s\S]+)\s+(?:is\s+not\s+equal\s+to|is\s+something\s+other\s+than|does\s+not\s+equal)\s+([\s\S]+?)$",
        c,
    ) {
        return Ok(leaf(map_subject_to_keyword(g(&m, 1).unwrap_or(""))?, "neq", parse_literal(g(&m, 2).unwrap_or(""), strings)?));
    }
    if let Some(m) = exec(r"(?i)^([\s\S]+)\s+(?:is\s+equal\s+to|equals|(?:is|was)\s+sent\s+(?:by|over|via))\s+([\s\S]+?)$", c) {
        return Ok(leaf(map_subject_to_keyword(g(&m, 1).unwrap_or(""))?, "eq", parse_literal(g(&m, 2).unwrap_or(""), strings)?));
    }
    if let Some(m) = exec(r"(?i)^([\s\S]+)\s+is\s+not\s+([\s\S]+?)$", c) {
        return Ok(leaf(map_subject_to_keyword(g(&m, 1).unwrap_or(""))?, "neq", parse_literal(g(&m, 2).unwrap_or(""), strings)?));
    }
    if let Some(m) = exec(r"(?i)^([\s\S]+)\s+(?:is|was)\s+([\s\S]+?)$", c) {
        return Ok(leaf(map_subject_to_keyword(g(&m, 1).unwrap_or(""))?, "eq", parse_literal(g(&m, 2).unwrap_or(""), strings)?));
    }
    Err(format!("Could not parse leaf condition: \"{c}\""))
}

// ---------- Splitting ----------

fn is_incomplete_quantity(before: &str) -> bool {
    let seg = replace1(r"(?i)^[\s,]*(?:(?:and|or)\s+)?(?:both|either)?\s*", before, "");
    let seg = seg.trim();
    if !test(
        r"(?i)^(?:the\s+)?(?:number|count|total|sum|largest|maximum|max|highest|biggest|smallest|how\s+many|amount\s+of)\b",
        seg,
    ) {
        return false;
    }
    let head = replace1(r"(?i)\b(?:whose|that\s+(?:is|are|was|were))\s+[\s\S]*$", seg, "");
    !test(
        r"(?i)\b(?:is|are|was|were|equals?|reaches|exceeds|contains)\b|\bor\s+(?:more|less)\b|\bat\s+(?:least|most)\b|\b(?:more|less|fewer)\s+than\b",
        &head,
    )
}

const EVENT_JOIN_BEFORE: &str = r"(?i)(?:transfers?|logins?|mfs\s+cash-?outs?|card\s+payments?|bill\s+payments?)$";
const EVENT_JOIN_AFTER: &str = r"(?i)^(?:transfers?|logins?|mfs\s+cash-?outs?|card\s+payments?|bill\s+payments?)\b";
const NOT_A_SPLIT_AFTER: &str = r"(?i)^(?:more|less|null|fewer|older|greater|higher|lower)\b";
const LIST_SEP: &str = r"(?i)^\s*(?:,\s*(?:or|and)\s+|,\s+|\s+(?:or|and)\s+)";
const NEXT_BREAK: &str = r"(?i)\s*(?:,\s*(?:or|and)\s+|,\s+|\s+(?:or|and)\s+)";

fn next_token(after: &str) -> String {
    match crate::rx::rx(NEXT_BREAK).find(after) {
        Ok(Some(m)) => after[..m.start()].trim().to_string(),
        _ => after.trim().to_string(),
    }
}

#[derive(PartialEq)]
enum Kind {
    All,
    Any,
    Single,
}

fn split_top_level(input: &str, strings: &[String], allow_bare_comma: bool) -> (Kind, Vec<String>) {
    let s = input.trim();
    let mut tokens: Vec<String> = Vec::new();
    let mut seps: Vec<&str> = Vec::new();
    let mut i = 0usize;
    let mut paren = 0i32;
    let mut pair = 0i32;
    let mut in_list = false;
    let mut last = 0usize;

    let entered_list = |last: usize, pos: usize| -> bool {
        let slice = s[last..pos].to_lowercase();
        test(
            r"\b(?:(?:one\s+of|none\s+of|not\s+one\s+of)(?:\s+(?:these|the\s+following))?|in\s+(?:these|the\s+following)|contains\s+any(?:\s+of\s+(?:these|the\s+following))?(?:\s*,?\s*ignoring\s+case)?)\s*:?\s*$",
            &slice,
        )
    };

    while i < s.len() {
        let ch = s[i..].chars().next().unwrap();
        let rest = &s[i..];
        if ch == '(' {
            paren += 1;
            i += 1;
            continue;
        }
        if ch == ')' {
            if paren > 0 {
                paren -= 1;
            }
            i += 1;
            continue;
        }
        if paren > 0 {
            i += ch.len_utf8();
            continue;
        }

        if test(r"(?i)^(?:both|either)\b", rest)
            && (i == 0 || prev_char(s, i).map_or(false, |p| p.is_whitespace() || p == ',' || p == '('))
            && !test(r"(?i)^(?:both\s+of\s+those|both\s+ends)", rest)
        {
            pair += 1;
        }

        if !in_list && entered_list(last, i) {
            in_list = true;
        }

        if in_list {
            if let Some(len) = match_len(LIST_SEP, rest) {
                let after = &s[i + len..];
                if looks_like_literal_item(&next_token(after), strings) {
                    i += len;
                    continue;
                } else {
                    in_list = false;
                }
            }
        }

        if pair > 0 {
            if let Some(len) = match_len(r"(?i)^(?:,\s*(?:and|or)\s+|\s+(?:and|or)\s+)", rest) {
                let first_ws = rest.chars().next().map_or(false, |c| c.is_whitespace());
                let prev_non_ws = prev_char(s, i).map_or(false, |p| !p.is_whitespace());
                if i == 0 || !first_ws || prev_non_ws {
                    let before = &s[last..i];
                    let after = &s[i + len..];
                    let event_join = test(EVENT_JOIN_BEFORE, before) && test(EVENT_JOIN_AFTER, after);
                    if !event_join && !test(NOT_A_SPLIT_AFTER, after) {
                        pair -= 1;
                        i += len;
                        continue;
                    }
                }
            }
            i += ch.len_utf8();
            continue;
        }

        if let Some(len) = match_len(
            r"(?i)^(?:,\s*(?:and\s+)?on\s+top\s+of\s+(?:both\s+of\s+those|all\s+of\s+those|that)\s*,?\s*|,\s+and\s+|\s+and\s+)",
            rest,
        ) {
            let after = &s[i + len..];
            if !test(r"(?i)^(?:so\s+on)\b", after) && !is_incomplete_quantity(&s[last..i]) {
                tokens.push(s[last..i].trim().to_string());
                seps.push("and");
                i += len;
                last = i;
                continue;
            }
        }

        if let Some(len) = match_len(r"(?i)^(?:,\s+or\s+|\s+or\s+)", rest) {
            let before = &s[last..i];
            let after = &s[i + len..];
            let event_join = test(EVENT_JOIN_BEFORE, before) && test(EVENT_JOIN_AFTER, after);
            if !event_join && !test(NOT_A_SPLIT_AFTER, after) && !is_incomplete_quantity(before) {
                tokens.push(before.trim().to_string());
                seps.push("or");
                i += len;
                last = i;
                continue;
            }
        }

        if allow_bare_comma && ch == ',' {
            let after = s[i + 1..].trim();
            if !test(r"(?i)^(?:ignoring\s+case|which\s+is\s+always)\b", after)
                && !test(r"(?i)^(?:mfs\s+cash-?outs?|card\s+payments?|bill\s+payments?)\b", after)
            {
                tokens.push(s[last..i].trim().to_string());
                seps.push("comma");
                i += 1;
                last = i;
                continue;
            }
        }

        i += ch.len_utf8();
    }

    tokens.push(s[last..].trim().to_string());
    let items: Vec<String> = tokens.into_iter().filter(|t| !t.is_empty()).collect();
    if items.len() <= 1 {
        return (Kind::Single, items);
    }
    let has_or = seps.contains(&"or");
    let has_and = seps.contains(&"and");
    if has_or && !has_and {
        return (Kind::Any, items);
    }
    if has_and && !has_or {
        return (Kind::All, items);
    }
    (if has_or { Kind::Any } else { Kind::All }, items)
}

fn split_binary_pair(body: &str, both: bool, strings: &[String]) -> Option<(String, String)> {
    let target = if both { "and" } else { "or" };
    let mut paren = 0i32;
    let mut pair = 0i32;
    let mut in_list = false;
    let mut i = 0usize;

    while i < body.len() {
        let ch = body[i..].chars().next().unwrap();
        let rest = &body[i..];
        if ch == '(' {
            paren += 1;
            i += 1;
            continue;
        }
        if ch == ')' {
            if paren > 0 {
                paren -= 1;
            }
            i += 1;
            continue;
        }
        if paren > 0 {
            i += ch.len_utf8();
            continue;
        }

        if test(r"(?i)^(?:both|either)\b", rest)
            && (i == 0 || prev_char(body, i).map_or(false, |p| p.is_whitespace() || p == ',' || p == '('))
            && !test(r"(?i)^(?:both\s+of\s+those|both\s+ends)", rest)
        {
            pair += 1;
        }

        let prefix = body[..i].to_lowercase();
        if !in_list
            && test(
                r"\b(?:(?:one\s+of|none\s+of|not\s+one\s+of)(?:\s+(?:these|the\s+following))?|in\s+(?:these|the\s+following)|contains\s+any(?:\s+of\s+(?:these|the\s+following))?(?:\s*,?\s*ignoring\s+case)?)\s*:?\s*$",
                &prefix,
            )
        {
            in_list = true;
        }

        if let Some(m) = exec(r"(?i)^(?:,\s*)?\s*(and|or)\s+", rest) {
            let prev_ok = i == 0 || prev_char(body, i).map_or(false, |p| p.is_whitespace() || p == ',' || p == ')' || p.is_alphanumeric() || p == '_');
            if prev_ok {
                let whole_len = m[0].as_ref().map_or(0, |x| x.len());
                let op = m[1].as_deref().unwrap_or("").to_lowercase();
                let before = &body[..i];
                let after = &body[i + whole_len..];
                let event_join = test(EVENT_JOIN_BEFORE, before) && test(EVENT_JOIN_AFTER, after);
                let skip = event_join
                    || is_incomplete_quantity(before)
                    || (op == "or" && test(NOT_A_SPLIT_AFTER, after));
                if !skip {
                    let mut still_list = false;
                    if in_list {
                        if looks_like_literal_item(&next_token(after), strings) {
                            still_list = true;
                        } else {
                            in_list = false;
                        }
                    }
                    if !still_list {
                        if pair > 0 {
                            pair -= 1;
                            i += whole_len;
                            continue;
                        }
                        if op == target {
                            return Some((before.trim().to_string(), after.trim().to_string()));
                        }
                    }
                }
            }
        }
        i += ch.len_utf8();
    }
    None
}

const ALL_COLON: &str = r"(?i)^(?:(?:all|each|every\s+one)(?:\s+(?:two|three|four|five|six|seven|eight|nine|ten|\d+))?\s+of\s+(?:these|the\s+following)(?:\s+(?:two|three|four|five|six|seven|eight|nine|ten|\d+))?(?:\s+(?:conditions|things|checks))?|(?:the\s+following\s+)?(?:two|three|four|five|six|seven|eight|nine|ten|\d+)\s+(?:things|conditions|checks))(?:\s+(?:are\s+(?:all\s+)?(?:true|met)|is\s+(?:true|met)|hold|holds|apply|applies|come\s+together|all\s+hold|all\s+apply))?\s*:\s*([\s\S]+)$";
const ANY_COLON: &str = r"(?i)^(?:any(?:\s+one)?\s+of\s+(?:these|the\s+following)(?:\s+(?:two|three|four|five|six|seven|eight|nine|ten|\d+))?(?:\s+(?:conditions|things|checks))?|(?:at\s+least\s+)?one\s+of\s+(?:these|the\s+following)(?:\s+(?:two|three|four|five|six|seven|eight|nine|ten|\d+))?(?:\s+(?:conditions|things|checks))?)(?:\s+(?:is\s+(?:true|met)|are\s+(?:true|met)|holds?|applies|apply))?\s*:\s*([\s\S]+)$";
const NOT_PREFIX: &str = r"(?i)^(?:it\s+is\s+not\s+the\s+case\s+that|it's\s+not\s+the\s+case\s+that|not\s+the\s+case\s+that)\s+([\s\S]+)$";

fn parse_items(items: Vec<String>, strings: &[String]) -> Vec<Cond> {
    items.iter().map(|it| parse_condition(it, strings, false)).collect()
}

fn parse_condition(raw: &str, strings: &[String], allow_bare_comma: bool) -> Cond {
    let text = strip_leading_connectors(&strip_trailing_punct(&clean(raw)));
    let text = unwrap_outer_parens(&text);
    let t = text.as_str();

    if test(
        r"(?i)^(?:all|every)(?:\s+conditions)?\s+(?:of|in)\s+an?\s+empty\s+list(?:\s+of\s+conditions)?(?:\s+are\s+met)?(?:\s*,?\s*which\s+is\s+always\s+true)?$",
        t,
    ) {
        return Cond::All { all: vec![] };
    }
    if test(
        r"(?i)^(?:any(?:\s+one)?|at\s+least\s+one)(?:\s+condition)?\s+(?:of|in)\s+an?\s+empty\s+list(?:\s+of\s+conditions)?(?:\s+is\s+met)?(?:\s*,?\s*which\s+is\s+always\s+false)?$",
        t,
    ) {
        return Cond::Any { any: vec![] };
    }

    if let Some(m) = exec(ALL_COLON, t) {
        let (_, items) = split_top_level(g(&m, 1).unwrap_or(""), strings, true);
        return Cond::All { all: parse_items(items, strings) };
    }
    if let Some(m) = exec(ANY_COLON, t) {
        let (_, items) = split_top_level(g(&m, 1).unwrap_or(""), strings, true);
        return Cond::Any { any: parse_items(items, strings) };
    }

    // Negated colon list covers the rest of the text.
    if let Some(m) = exec(NOT_PREFIX, t) {
        let inner = g(&m, 1).unwrap_or("").trim().to_string();
        if test(ALL_COLON, &inner) || test(ANY_COLON, &inner) {
            return Cond::Not { not: Box::new(parse_condition(&inner, strings, false)) };
        }
    }

    let (kind, items) = split_top_level(t, strings, allow_bare_comma);
    match kind {
        Kind::All => return Cond::All { all: parse_items(items, strings) },
        Kind::Any => return Cond::Any { any: parse_items(items, strings) },
        Kind::Single => {}
    }

    if let Some(m) = exec(NOT_PREFIX, t) {
        let inner = g(&m, 1).unwrap_or("").trim().to_string();
        if test(r"(?i)^(?:both|either|all\s+of|any(?:\s+one)?\s+of|at\s+least\s+one\s+of|\w+\s+things)", &inner) {
            return Cond::Not { not: Box::new(parse_condition(&inner, strings, allow_bare_comma)) };
        }
    }

    if test(r"(?i)^both\s+", t) {
        let body = replace1(r"(?i)^both\s+", t, "");
        if let Some((a, b)) = split_binary_pair(&body, true, strings) {
            return Cond::All { all: vec![parse_condition(&a, strings, false), parse_condition(&b, strings, false)] };
        }
    }
    if test(r"(?i)^either\s+", t) {
        let body = replace1(r"(?i)^either\s+", t, "");
        if let Some((a, b)) = split_binary_pair(&body, false, strings) {
            return Cond::Any { any: vec![parse_condition(&a, strings, false), parse_condition(&b, strings, false)] };
        }
    }

    if let Some(m) = exec(NOT_PREFIX, t) {
        return Cond::Not { not: Box::new(parse_condition(g(&m, 1).unwrap_or(""), strings, false)) };
    }

    match parse_leaf(t, strings) {
        Ok(c) => c,
        Err(e) => leaf(UNPARSED_FACT, "eq", Value::String(e)),
    }
}

// ---------- Fault isolation ----------

/// (contains a marker, a marker sits under a `not`)
fn contains_unparsed(node: &Cond, under_not: bool) -> (bool, bool) {
    match node {
        Cond::All { all: kids } | Cond::Any { any: kids } => kids.iter().fold((false, false), |acc, k| {
            let r = contains_unparsed(k, under_not);
            (acc.0 || r.0, acc.1 || r.1)
        }),
        Cond::Not { not } => contains_unparsed(not, true),
        Cond::Leaf { fact, .. } => {
            let m = fact == UNPARSED_FACT;
            (m, m && under_not)
        }
    }
}

fn neutralize(node: &Cond) -> Cond {
    match node {
        Cond::All { all } => Cond::All { all: all.iter().map(neutralize).collect() },
        Cond::Any { any } => Cond::Any { any: any.iter().map(neutralize).collect() },
        Cond::Not { not } => Cond::Not { not: Box::new(neutralize(not)) },
        Cond::Leaf { fact, .. } if fact == UNPARSED_FACT => Cond::Any { any: vec![] },
        other => other.clone(),
    }
}

fn collect_facts(node: &Cond, out: &mut Vec<String>) {
    match node {
        Cond::All { all: kids } | Cond::Any { any: kids } => kids.iter().for_each(|k| collect_facts(k, out)),
        Cond::Not { not } => collect_facts(not, out),
        Cond::Leaf { fact, .. } => {
            if !out.contains(fact) {
                out.push(fact.clone());
            }
        }
    }
}

/// Input rule as it arrives in a ruleset.
#[derive(Debug, Clone)]
pub struct RawRule {
    pub id: String,
    pub priority: i64,
    pub enabled: bool,
    pub text: String,
}

fn compile_rule_inner(raw: &RawRule) -> R<CompiledRule> {
    let (masked, strings) = mask_quoted_strings(&raw.text)?;
    let (rest, stop) = extract_stop_flag(&masked)?;
    let (cond_text, outcome) = split_condition_and_outcome(&rest)?;
    let when = parse_condition(&cond_text, &strings, false);
    let mut facts = Vec::new();
    collect_facts(&when, &mut facts);
    Ok(CompiledRule {
        id: raw.id.clone(),
        priority: raw.priority,
        enabled: raw.enabled,
        when,
        then: outcome,
        stop,
        referenced_facts: facts,
    })
}

/// Strict compile: fails when any part of the text cannot be read.
pub fn compile_rule_strict(raw: &RawRule) -> R<CompiledRule> {
    let rule = compile_rule_inner(raw)?;
    if contains_unparsed(&rule.when, false).0 {
        return Err(format!("Unreadable condition in rule {}", raw.id));
    }
    Ok(rule)
}

/// Resilient compile used by the service: one unreadable rule never costs the whole ruleset.
pub fn compile_rule(raw: &RawRule) -> CompiledRule {
    match compile_rule_inner(raw) {
        Ok(rule) => {
            let (any, under_not) = contains_unparsed(&rule.when, false);
            if !any {
                return rule;
            }
            eprintln!("[compiler] rule {}: unreadable condition part, text: {}", raw.id, raw.text);
            let when = if under_not { Cond::Any { any: vec![] } } else { neutralize(&rule.when) };
            let referenced_facts = rule.referenced_facts.iter().filter(|f| *f != UNPARSED_FACT).cloned().collect();
            CompiledRule { when, referenced_facts, ..rule }
        }
        Err(e) => {
            eprintln!("[compiler] rule {}: {e}; rule will never match. text: {}", raw.id, raw.text);
            CompiledRule {
                id: raw.id.clone(),
                priority: raw.priority,
                enabled: raw.enabled,
                when: Cond::Any { any: vec![] },
                then: Outcome { decision: "APPROVE".into(), reason: "NONE".into(), freeze: false },
                stop: false,
                referenced_facts: vec![],
            }
        }
    }
}

/// Compiles a validated ruleset JSON object. Never fails.
pub fn compile_ruleset(raw: &Value) -> CompiledRuleset {
    let mut rules: Vec<CompiledRule> = raw
        .get("rules")
        .and_then(|r| r.as_array())
        .map(|arr| {
            arr.iter()
                .map(|r| {
                    compile_rule(&RawRule {
                        id: get_str(r, "id").unwrap_or("").to_string(),
                        priority: get_int(r, "priority").unwrap_or(0),
                        enabled: get_path(r, "enabled").and_then(|v| v.as_bool()).unwrap_or(false),
                        text: get_str(r, "text").unwrap_or("").to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    // Priority ascending, then id by code point (UTF-8 byte order preserves code point order).
    rules.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));

    let mut enabled_facts: Vec<String> = Vec::new();
    for r in rules.iter().filter(|r| r.enabled) {
        for f in &r.referenced_facts {
            if is_known_non_event_fact(f) && !enabled_facts.contains(f) {
                enabled_facts.push(f.clone());
            }
        }
    }
    CompiledRuleset {
        version: get_str(raw, "version").unwrap_or("").to_string(),
        default: RuleDefault {
            decision: get_str(raw, "default.decision").unwrap_or("APPROVE").to_string(),
            reason: get_str(raw, "default.reason").unwrap_or("NONE").to_string(),
        },
        rules,
        enabled_facts,
    }
}
