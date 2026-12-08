//! Go's compact `json.Marshal` of a decoded JSON value, for the config files
//! a turn writes: object keys sorted (Go sorts map keys; `serde_json::Map`
//! is ordered the same way) and strings HTML-escaped as encoding/json does,
//! so generated files are byte-identical to the Go runner's.

use serde_json::Value;

use crate::gocompat::go_json_string;

pub(super) fn marshal(v: &Value) -> String {
    let mut out = String::new();
    write(&mut out, v);
    out
}

fn write(out: &mut String, v: &Value) {
    match v {
        Value::String(s) => out.push_str(&go_json_string(s)),
        Value::Array(xs) => {
            out.push('[');
            for (i, x) in xs.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write(out, x);
            }
            out.push(']');
        }
        Value::Object(m) => {
            out.push('{');
            for (i, (k, x)) in m.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&go_json_string(k));
                out.push(':');
                write(out, x);
            }
            out.push('}');
        }
        // Only integers, booleans and null occur in these files, which
        // serde_json writes exactly as Go does.
        Value::Null | Value::Bool(_) | Value::Number(_) => out.push_str(&v.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn sorts_keys_and_escapes_like_go() {
        let v = json!({"b": [1, true, null], "a": "<x> & \u{2028}"});
        assert_eq!(
            marshal(&v),
            r#"{"a":"\u003cx\u003e \u0026 \u2028","b":[1,true,null]}"#
        );
    }
}
