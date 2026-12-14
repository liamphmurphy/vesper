//! Typed free-form JSON for the FFI boundary, and serde decoders the shells use instead of
//! Swift `Codable`.
//!
//! - [`FoJsonValue`] replaces JSON *strings* crossing UniFFI (`propertiesJson`, `payloadJson`, …).
//!   It *is* Swift's `JSONValue` (`VesperAPIRuntime` declares `typealias JSONValue = FoJsonValue`):
//!   an `indirect enum` with cases `null`, `bool`, `int` (Swift `Int`, via [`FoInt`]), `double`,
//!   `string`, `array` and `object`. Integers that fit `i64` stay exact.
//! - [`fo_json_decoder!`] exports `fn name(bytes: Vec<u8>) -> Result<T, FoDecodeError>` for a
//!   `serde::Deserialize` record, so a shell can hand raw response bytes to Rust and get typed
//!   UniFFI records back (Swift: `API.listX().decoded(by: decodeX)`).

use std::collections::HashMap;
use std::fmt;

use serde::de::Deserializer;
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};

use crate::int::FoInt;

/// Free-form JSON (`additionalProperties: true`, untyped members) as a UniFFI enum.
#[derive(Debug, Clone, PartialEq, Default, uniffi::Enum)]
pub enum FoJsonValue {
    #[default]
    Null,
    Bool(bool),
    Int(FoInt),
    Double(f64),
    String(String),
    Array(Vec<FoJsonValue>),
    Object(HashMap<String, FoJsonValue>),
}

impl FoJsonValue {
    /// The member `key` of an object, if this is an object and has it.
    pub fn get(&self, key: &str) -> Option<&FoJsonValue> {
        match self {
            FoJsonValue::Object(map) => map.get(key),
            _ => None,
        }
    }

    /// The string, if this is a string.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            FoJsonValue::String(s) => Some(s),
            _ => None,
        }
    }

    /// The number as `f64`, if this is an integer or a double.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            FoJsonValue::Int(i) => Some(i.0 as f64),
            FoJsonValue::Double(d) => Some(*d),
            _ => None,
        }
    }
}

impl From<serde_json::Value> for FoJsonValue {
    fn from(value: serde_json::Value) -> Self {
        match value {
            serde_json::Value::Null => FoJsonValue::Null,
            serde_json::Value::Bool(b) => FoJsonValue::Bool(b),
            serde_json::Value::Number(n) => match n.as_i64() {
                Some(i) => FoJsonValue::Int(FoInt(i)),
                None => FoJsonValue::Double(n.as_f64().unwrap_or(0.0)),
            },
            serde_json::Value::String(s) => FoJsonValue::String(s),
            serde_json::Value::Array(items) => {
                FoJsonValue::Array(items.into_iter().map(FoJsonValue::from).collect())
            }
            serde_json::Value::Object(map) => FoJsonValue::Object(
                map.into_iter()
                    .map(|(k, v)| (k, FoJsonValue::from(v)))
                    .collect(),
            ),
        }
    }
}

impl From<&FoJsonValue> for serde_json::Value {
    fn from(value: &FoJsonValue) -> Self {
        match value {
            FoJsonValue::Null => serde_json::Value::Null,
            FoJsonValue::Bool(b) => serde_json::Value::Bool(*b),
            FoJsonValue::Int(i) => serde_json::Value::from(i.0),
            FoJsonValue::Double(d) => serde_json::Number::from_f64(*d)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null),
            FoJsonValue::String(s) => serde_json::Value::String(s.clone()),
            FoJsonValue::Array(items) => {
                serde_json::Value::Array(items.iter().map(serde_json::Value::from).collect())
            }
            FoJsonValue::Object(map) => serde_json::Value::Object(
                map.iter()
                    .map(|(k, v)| (k.clone(), serde_json::Value::from(v)))
                    .collect(),
            ),
        }
    }
}

impl Serialize for FoJsonValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serde_json::Value::from(self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for FoJsonValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        serde_json::Value::deserialize(deserializer).map(FoJsonValue::from)
    }
}

/// Parses JSON text into a [`FoJsonValue`]; `None` when it isn't valid JSON.
#[uniffi::export]
pub fn fo_json_value_parse(json: String) -> Option<FoJsonValue> {
    serde_json::from_str::<serde_json::Value>(&json)
        .ok()
        .map(FoJsonValue::from)
}

/// Serializes a [`FoJsonValue`] as compact JSON text (non-finite doubles become `null`).
#[uniffi::export]
pub fn fo_json_value_to_string(value: FoJsonValue) -> String {
    serde_json::Value::from(&value).to_string()
}

/// A response body Rust could not decode into the expected record.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum FoDecodeError {
    Invalid { message: String },
}

impl fmt::Display for FoDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FoDecodeError::Invalid { message } => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for FoDecodeError {}

impl From<serde_json::Error> for FoDecodeError {
    fn from(err: serde_json::Error) -> Self {
        FoDecodeError::Invalid {
            message: err.to_string(),
        }
    }
}

/// Decodes `bytes` as JSON into `T` (the body of every [`fo_json_decoder!`] export).
pub fn fo_decode_json<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> Result<T, FoDecodeError> {
    serde_json::from_slice(bytes).map_err(FoDecodeError::from)
}

/// Exports a UniFFI decoder `fn $name(bytes: Vec<u8>) -> Result<$ty, FoDecodeError>` for a
/// `serde::Deserialize` record. Use it in the crate that defines `$ty`:
///
/// ```ignore
/// vesper_client_foundation::fo_json_decoder!(
///     /// Decodes `GET /knowledge/pages`.
///     kn_decode_page_list -> KnPageList
/// );
/// ```
#[macro_export]
macro_rules! fo_json_decoder {
    ($(#[$meta:meta])* $name:ident -> $ty:ty) => {
        $(#[$meta])*
        #[uniffi::export]
        pub fn $name(bytes: Vec<u8>) -> Result<$ty, $crate::json_value::FoDecodeError> {
            $crate::json_value::fo_decode_json(&bytes)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_stay_exact_and_doubles_stay_doubles() {
        let v = fo_json_value_parse(r#"{"a":9007199254740993,"b":1.5,"c":[true,null,"x"]}"#.into())
            .expect("valid json");
        assert_eq!(
            v.get("a"),
            Some(&FoJsonValue::Int(FoInt(9_007_199_254_740_993)))
        );
        assert_eq!(v.get("b"), Some(&FoJsonValue::Double(1.5)));
        assert_eq!(
            v.get("c"),
            Some(&FoJsonValue::Array(vec![
                FoJsonValue::Bool(true),
                FoJsonValue::Null,
                FoJsonValue::String("x".into()),
            ]))
        );
    }

    #[test]
    fn round_trips_through_text() {
        let text = r#"{"k":[1,2.25,"s",{"n":null}]}"#;
        let v = fo_json_value_parse(text.into()).expect("valid json");
        let again = fo_json_value_parse(fo_json_value_to_string(v.clone())).expect("valid json");
        assert_eq!(v, again);
    }

    #[test]
    fn invalid_json_is_none_and_decode_error_carries_message() {
        assert_eq!(fo_json_value_parse("{".into()), None);
        let err = fo_decode_json::<FoJsonValue>(b"{").unwrap_err();
        assert!(matches!(err, FoDecodeError::Invalid { message } if !message.is_empty()));
    }

    #[derive(Debug, PartialEq, Deserialize)]
    struct Probe {
        id: String,
        #[serde(default)]
        props: HashMap<String, FoJsonValue>,
    }

    #[test]
    fn records_decode_free_form_members() {
        let probe: Probe = fo_decode_json(br#"{"id":"p1","props":{"tags":["a"],"n":3}}"#).unwrap();
        assert_eq!(probe.id, "p1");
        assert_eq!(probe.props.get("n"), Some(&FoJsonValue::Int(FoInt(3))));
    }
}
