//! Raw JSON member lookup (Go's `json.RawMessage` fields). Codex's MCP tool
//! results are shown to the person verbatim, exactly the bytes Codex sent,
//! and their size feeds the output tally; re-serializing a parsed `Value`
//! would reorder keys and change whitespace. The crate's serde_json has no
//! `raw_value` feature, so members are located by scanning one level of the
//! object and letting serde_json measure each nested value.

use serde::de::IgnoredAny;

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while b
        .get(i)
        .is_some_and(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r'))
    {
        i += 1;
    }
    i
}

/// The end of the JSON value starting at `start`.
fn value_end(b: &[u8], start: usize) -> Option<usize> {
    match b.get(start)? {
        b'{' | b'[' | b'"' => {
            // Self-delimiting values need no separator after them, so the
            // stream deserializer stops right at their end.
            let mut it =
                serde_json::Deserializer::from_slice(b.get(start..)?).into_iter::<IgnoredAny>();
            it.next()?.ok()?;
            Some(start + it.byte_offset())
        }
        _ => {
            // Numbers and literals end at the next delimiter.
            let mut j = start;
            while b
                .get(j)
                .is_some_and(|c| !matches!(c, b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r'))
            {
                j += 1;
            }
            (j > start).then_some(j)
        }
    }
}

/// The raw bytes of member `key` of the JSON object `obj` (the last one, as
/// Go keeps the last duplicate); `None` when it is absent or `obj` isn't an
/// object.
pub(super) fn field<'a>(obj: &'a [u8], key: &str) -> Option<&'a [u8]> {
    let mut i = skip_ws(obj, 0);
    if obj.get(i) != Some(&b'{') {
        return None;
    }
    i = skip_ws(obj, i + 1);
    if obj.get(i) == Some(&b'}') {
        return None;
    }
    let mut found = None;
    loop {
        let key_end = value_end(obj, i)?;
        let k: String = serde_json::from_slice(obj.get(i..key_end)?).ok()?;
        i = skip_ws(obj, key_end);
        if obj.get(i) != Some(&b':') {
            return None;
        }
        let start = skip_ws(obj, i + 1);
        let end = value_end(obj, start)?;
        if k == key {
            found = obj.get(start..end);
        }
        i = skip_ws(obj, end);
        match obj.get(i)? {
            b',' => i = skip_ws(obj, i + 1),
            b'}' => return found,
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::field;

    #[test]
    fn finds_members_verbatim() {
        let b = br#" {"a": 1, "result" : {"content": [ ], "isError": true} ,"n":null,"s":"x\"}","last":[1, {"b":2}]} "#;
        assert_eq!(field(b, "a"), Some(&b"1"[..]));
        assert_eq!(
            field(b, "result"),
            Some(&br#"{"content": [ ], "isError": true}"#[..])
        );
        assert_eq!(field(b, "n"), Some(&b"null"[..]));
        assert_eq!(field(b, "s"), Some(&br#""x\"}""#[..]));
        assert_eq!(field(b, "last"), Some(&br#"[1, {"b":2}]"#[..]));
        assert_eq!(field(b, "missing"), None);
        assert_eq!(field(br#"{"k":1,"k":2}"#, "k"), Some(&b"2"[..]));
        assert_eq!(field(b"{}", "k"), None);
        assert_eq!(field(b"[1]", "k"), None);
        assert_eq!(field(br#"{"k":"#, "k"), None);
    }
}
