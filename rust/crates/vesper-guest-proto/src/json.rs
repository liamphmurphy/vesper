//! JSON encoding that matches Go's `encoding/json` byte for byte for the
//! shapes this protocol uses, so frames written here equal the Go host's.
//!
//! Go differs from serde_json's defaults in two ways that matter:
//! - `json.Marshal` escapes `<`, `>`, `&`, U+2028 and U+2029 inside strings.
//! - `[]byte` is a base64 (standard, padded) string.
//!
//! Struct field order and sorted map keys (`BTreeMap`) already match. Go writes
//! `null` for a nil slice or map; these types always write `[]`/`{}`, and
//! decode `null` as empty, which Go's decoder treats the same way.

use std::io;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::ser::Formatter;
use serde_json::value::RawValue;

struct GoFormatter;

impl Formatter for GoFormatter {
    fn write_string_fragment<W: ?Sized + io::Write>(
        &mut self,
        writer: &mut W,
        fragment: &str,
    ) -> io::Result<()> {
        let mut start = 0;
        for (i, ch) in fragment.char_indices() {
            let escaped: &[u8] = match ch {
                '<' => b"\\u003c",
                '>' => b"\\u003e",
                '&' => b"\\u0026",
                '\u{2028}' => b"\\u2028",
                '\u{2029}' => b"\\u2029",
                _ => continue,
            };
            writer.write_all(&fragment.as_bytes()[start..i])?;
            writer.write_all(escaped)?;
            start = i + ch.len_utf8();
        }
        writer.write_all(&fragment.as_bytes()[start..])
    }
}

/// Encodes `v` exactly as Go's `json.Marshal` would.
pub fn marshal<T: Serialize + ?Sized>(v: &T) -> serde_json::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(128);
    let mut ser = serde_json::Serializer::with_formatter(&mut out, GoFormatter);
    v.serialize(&mut ser)?;
    Ok(out)
}

/// Encodes `v` as a raw JSON value (Go `json.RawMessage`).
pub(crate) fn marshal_raw<T: Serialize + ?Sized>(v: &T) -> serde_json::Result<Box<RawValue>> {
    let text = String::from_utf8(marshal(v)?).map_err(serde::ser::Error::custom)?;
    RawValue::from_string(text)
}

/// `skip_serializing_if` for Go `omitempty` on scalars and strings.
pub(crate) fn is_zero<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// Decodes `null` as the default, as Go does for slices and maps.
pub(crate) fn null_as_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// Go `[]byte` JSON encoding: standard padded base64.
pub(crate) mod base64_bytes {
    use super::*;

    pub(crate) fn serialize<S: Serializer>(b: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(b))
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        match Option::<String>::deserialize(d)? {
            None => Ok(Vec::new()),
            Some(s) => STANDARD.decode(s).map_err(serde::de::Error::custom),
        }
    }
}
