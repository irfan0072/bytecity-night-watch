//! Canonical JSON (keys sorted at every level) for duplicate vs PAYLOAD_MISMATCH checks.

use crate::types::as_int;
use serde_json::Value;

pub fn canonical_json(v: &Value) -> String {
    let mut out = String::new();
    write(v, &mut out);
    out
}

fn write(v: &Value, out: &mut String) {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String((*k).clone()).to_string());
                out.push(':');
                write(&map[*k], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write(item, out);
            }
            out.push(']');
        }
        // 1 and 1.0 are the same JSON number.
        Value::Number(_) => match as_int(v) {
            Some(i) => out.push_str(&i.to_string()),
            None => out.push_str(&v.to_string()),
        },
        other => out.push_str(&other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn key_order_and_number_form_do_not_matter() {
        assert_eq!(canonical_json(&json!({"b": 1, "a": [1.0, {"d": 2, "c": 3}]})), r#"{"a":[1,{"c":3,"d":2}],"b":1}"#);
    }
}
