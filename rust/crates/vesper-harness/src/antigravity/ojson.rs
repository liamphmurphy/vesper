//! JSON that keeps object members in document order, as Python's `dict`
//! does. The native agy hook and launcher replace Python scripts whose output
//! (hook answers, policy request bodies, files under `$HOME`) follows insertion
//! order, while `serde_json::Map` sorts its keys; this type lets them print
//! the same bytes. It also stands in for Go's `json.RawMessage` where the
//! adapter echoes a value it never interprets.

use std::fmt;

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Number, Value};

use crate::policy::python_json_dumps;

/// A JSON value with ordered objects.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum OValue {
    #[default]
    Null,
    Bool(bool),
    Number(Number),
    String(String),
    Array(Vec<OValue>),
    Object(OMap),
}

/// A JSON object in insertion order with Python `dict` semantics: assigning
/// an existing key replaces its value in place.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OMap(Vec<(String, OValue)>);

impl OMap {
    pub fn new() -> OMap {
        OMap(Vec::new())
    }

    pub fn get(&self, key: &str) -> Option<&OValue> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// `d[key] = value`.
    pub fn insert(&mut self, key: impl Into<String>, value: OValue) {
        let key = key.into();
        match self.0.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => self.0.push((key, value)),
        }
    }

    /// `d.pop(key, None)`.
    pub fn remove(&mut self, key: &str) -> Option<OValue> {
        let i = self.0.iter().position(|(k, _)| k == key)?;
        Some(self.0.remove(i).1)
    }

    /// `d.update(other)`.
    pub fn update(&mut self, other: &OMap) {
        for (k, v) in &other.0 {
            self.insert(k.clone(), v.clone());
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &OValue)> {
        self.0.iter().map(|(k, v)| (k, v))
    }

    /// The members as a `serde_json::Map` (keys sorted, as Go's maps marshal).
    pub fn to_serde(&self) -> serde_json::Map<String, Value> {
        self.0
            .iter()
            .map(|(k, v)| (k.clone(), v.to_serde()))
            .collect()
    }

    pub fn from_serde(m: &serde_json::Map<String, Value>) -> OMap {
        OMap(
            m.iter()
                .map(|(k, v)| (k.clone(), OValue::from_serde(v)))
                .collect(),
        )
    }
}

impl<const N: usize> From<[(&str, OValue); N]> for OMap {
    fn from(members: [(&str, OValue); N]) -> OMap {
        let mut m = OMap::new();
        for (k, v) in members {
            m.insert(k, v);
        }
        m
    }
}

impl From<&str> for OValue {
    fn from(s: &str) -> OValue {
        OValue::String(s.to_string())
    }
}

impl From<String> for OValue {
    fn from(s: String) -> OValue {
        OValue::String(s)
    }
}

impl From<OMap> for OValue {
    fn from(m: OMap) -> OValue {
        OValue::Object(m)
    }
}

impl OValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            OValue::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&OMap> {
        match self {
            OValue::Object(m) => Some(m),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, OValue::Null)
    }

    /// Python's truthiness of the decoded value.
    pub fn truthy(&self) -> bool {
        match self {
            OValue::Null => false,
            OValue::Bool(b) => *b,
            OValue::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
            OValue::String(s) => !s.is_empty(),
            OValue::Array(a) => !a.is_empty(),
            OValue::Object(m) => !m.is_empty(),
        }
    }

    /// The Python type name, for the messages Python's exceptions carry.
    pub fn py_type(&self) -> &'static str {
        match self {
            OValue::Null => "NoneType",
            OValue::Bool(_) => "bool",
            OValue::Number(n) if n.is_f64() => "float",
            OValue::Number(_) => "int",
            OValue::String(_) => "str",
            OValue::Array(_) => "list",
            OValue::Object(_) => "dict",
        }
    }

    pub fn to_serde(&self) -> Value {
        match self {
            OValue::Null => Value::Null,
            OValue::Bool(b) => Value::Bool(*b),
            OValue::Number(n) => Value::Number(n.clone()),
            OValue::String(s) => Value::String(s.clone()),
            OValue::Array(a) => Value::Array(a.iter().map(OValue::to_serde).collect()),
            OValue::Object(m) => Value::Object(m.to_serde()),
        }
    }

    pub fn from_serde(v: &Value) -> OValue {
        match v {
            Value::Null => OValue::Null,
            Value::Bool(b) => OValue::Bool(*b),
            Value::Number(n) => OValue::Number(n.clone()),
            Value::String(s) => OValue::String(s.clone()),
            Value::Array(a) => OValue::Array(a.iter().map(OValue::from_serde).collect()),
            Value::Object(m) => OValue::Object(OMap::from_serde(m)),
        }
    }

    /// Python's `json.dumps(v)`.
    pub fn py_dumps(&self) -> String {
        let mut out = String::new();
        self.write_py(&mut out, None, 0);
        out
    }

    /// Python's `json.dump(v, f, indent=2)`.
    pub fn py_dumps_indent(&self) -> String {
        let mut out = String::new();
        self.write_py(&mut out, Some(2), 0);
        out
    }

    fn write_py(&self, out: &mut String, indent: Option<usize>, depth: usize) {
        let newline = |out: &mut String, depth: usize| {
            if let Some(n) = indent {
                out.push('\n');
                out.push_str(&" ".repeat(n * depth));
            }
        };
        let sep = if indent.is_some() { "," } else { ", " };
        match self {
            OValue::Array(a) if !a.is_empty() => {
                out.push('[');
                for (i, item) in a.iter().enumerate() {
                    if i > 0 {
                        out.push_str(sep);
                    }
                    newline(out, depth + 1);
                    item.write_py(out, indent, depth + 1);
                }
                newline(out, depth);
                out.push(']');
            }
            OValue::Object(m) if !m.is_empty() => {
                out.push('{');
                for (i, (k, v)) in m.0.iter().enumerate() {
                    if i > 0 {
                        out.push_str(sep);
                    }
                    newline(out, depth + 1);
                    out.push_str(&python_json_dumps(&Value::String(k.clone())));
                    out.push_str(": ");
                    v.write_py(out, indent, depth + 1);
                }
                newline(out, depth);
                out.push('}');
            }
            OValue::Array(_) => out.push_str("[]"),
            OValue::Object(_) => out.push_str("{}"),
            scalar => out.push_str(&python_json_dumps(&scalar.to_serde())),
        }
    }

    /// Go's `json.Marshal` of the value without reordering: how the adapter
    /// shows a non-string tool output it echoes (Go printed the raw bytes).
    pub fn go_compact(&self) -> String {
        match self {
            OValue::String(s) => crate::gocompat::go_json_string(s),
            OValue::Array(a) => {
                let items: Vec<String> = a.iter().map(OValue::go_compact).collect();
                format!("[{}]", items.join(","))
            }
            OValue::Object(m) => {
                let items: Vec<String> =
                    m.0.iter()
                        .map(|(k, v)| {
                            format!("{}:{}", crate::gocompat::go_json_string(k), v.go_compact())
                        })
                        .collect();
                format!("{{{}}}", items.join(","))
            }
            scalar => scalar.to_serde().to_string(),
        }
    }
}

impl<'de> Deserialize<'de> for OValue {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<OValue, D::Error> {
        d.deserialize_any(OValueVisitor)
    }
}

struct OValueVisitor;

impl<'de> Visitor<'de> for OValueVisitor {
    type Value = OValue;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_bool<E>(self, v: bool) -> Result<OValue, E> {
        Ok(OValue::Bool(v))
    }

    fn visit_i64<E>(self, v: i64) -> Result<OValue, E> {
        Ok(OValue::Number(v.into()))
    }

    fn visit_u64<E>(self, v: u64) -> Result<OValue, E> {
        Ok(OValue::Number(v.into()))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<OValue, E> {
        Number::from_f64(v)
            .map(OValue::Number)
            .ok_or_else(|| E::custom("non-finite number"))
    }

    fn visit_str<E>(self, v: &str) -> Result<OValue, E> {
        Ok(OValue::String(v.to_string()))
    }

    fn visit_string<E>(self, v: String) -> Result<OValue, E> {
        Ok(OValue::String(v))
    }

    fn visit_unit<E>(self) -> Result<OValue, E> {
        Ok(OValue::Null)
    }

    fn visit_none<E>(self) -> Result<OValue, E> {
        Ok(OValue::Null)
    }

    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<OValue, D::Error> {
        OValue::deserialize(d)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<OValue, A::Error> {
        let mut out = Vec::new();
        while let Some(v) = seq.next_element()? {
            out.push(v);
        }
        Ok(OValue::Array(out))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<OValue, A::Error> {
        // A repeated key keeps its first position and its last value, as a
        // Python dict built by json.load does.
        let mut out = OMap::new();
        while let Some((k, v)) = map.next_entry::<String, OValue>()? {
            out.insert(k, v);
        }
        Ok(OValue::Object(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_document_order_and_prints_like_python() {
        let v: OValue =
            serde_json::from_str(r#"{"b": [1, 2.5, {}], "a": {"x": null, "é": true}, "b": []}"#)
                .unwrap();
        assert_eq!(
            v.py_dumps(),
            r#"{"b": [], "a": {"x": null, "\u00e9": true}}"#
        );
        let v: OValue = serde_json::from_str(r#"{"k": [1, {"z": []}], "e": {}}"#).unwrap();
        assert_eq!(
            v.py_dumps_indent(),
            "{\n  \"k\": [\n    1,\n    {\n      \"z\": []\n    }\n  ],\n  \"e\": {}\n}"
        );
        assert_eq!(v.go_compact(), r#"{"k":[1,{"z":[]}],"e":{}}"#);
    }

    #[test]
    fn truthiness() {
        for (json, want) in [
            ("0", false),
            ("0.0", false),
            ("2", true),
            ("\"\"", false),
            ("[]", false),
            ("{}", false),
            ("null", false),
            ("false", false),
            ("{\"a\":1}", true),
        ] {
            let v: OValue = serde_json::from_str(json).unwrap();
            assert_eq!(v.truthy(), want, "{json}");
        }
    }
}
