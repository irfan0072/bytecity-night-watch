//! Condition evaluation with strict typing (Rule Language §1.5).

use crate::types::Cond;
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

fn is_primitive(v: &Value) -> bool {
    matches!(v, Value::String(_) | Value::Number(_) | Value::Bool(_))
}

fn same_type_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        _ => false,
    }
}

fn same_type(a: &Value, b: &Value) -> bool {
    matches!(
        (a, b),
        (Value::String(_), Value::String(_)) | (Value::Bool(_), Value::Bool(_)) | (Value::Number(_), Value::Number(_))
    )
}

fn norm(s: &str) -> String {
    s.nfc().collect::<String>().to_lowercase()
}

/// `lookup` returns `None` for an absent fact and `Some(Null)` for a null one.
pub fn evaluate(node: &Cond, lookup: &dyn Fn(&str) -> Option<Value>) -> bool {
    match node {
        Cond::All { all } => all.iter().all(|c| evaluate(c, lookup)),
        Cond::Any { any } => any.iter().any(|c| evaluate(c, lookup)),
        Cond::Not { not } => !evaluate(not, lookup),
        Cond::Leaf { fact, op, value } => {
            let fv = lookup(fact).unwrap_or(Value::Null);
            if op == "is_missing" {
                return fv.is_null();
            }
            if fv.is_null() {
                return false;
            }
            match op.as_str() {
                "eq" => !value.is_array() && !value.is_null() && same_type_equal(&fv, value),
                "neq" => {
                    !value.is_array() && !value.is_null() && is_primitive(&fv) && same_type(&fv, value) && !same_type_equal(&fv, value)
                }
                "gt" | "gte" | "lt" | "lte" => match (fv.as_f64(), value.as_f64()) {
                    (Some(a), Some(b)) if fv.is_number() && value.is_number() => match op.as_str() {
                        "gt" => a > b,
                        "gte" => a >= b,
                        "lt" => a < b,
                        _ => a <= b,
                    },
                    _ => false,
                },
                "in" => match value {
                    Value::Array(list) if is_primitive(&fv) => list.iter().any(|el| same_type_equal(&fv, el)),
                    _ => false,
                },
                "not_in" => match value {
                    Value::Array(list) if is_primitive(&fv) => !list.iter().any(|el| same_type_equal(&fv, el)),
                    _ => false,
                },
                "contains_any" => match (&fv, value) {
                    (Value::String(s), Value::Array(list)) if !list.is_empty() => {
                        let hay = norm(s);
                        list.iter().any(|el| el.as_str().map_or(false, |n| hay.contains(&norm(n))))
                    }
                    _ => false,
                },
                _ => false,
            }
        }
    }
}
