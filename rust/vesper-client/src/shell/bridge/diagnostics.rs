//! MetricKit diagnostics naming, parsing, pruning, and export (`Diagnostics/DiagnosticsStore.swift`).

use std::collections::{BTreeMap, HashSet};

use serde_json::Value;

use super::common::{ShBrError, civil_to_unix_secs, unix_secs_to_civil};

const STAMP_LENGTH: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShBrDiagnosticsKind {
    Diagnostic,
    Metric,
}

impl ShBrDiagnosticsKind {
    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Diagnostic => "diagnostic",
            Self::Metric => "metric",
        }
    }

    pub fn from_raw(s: &str) -> Option<Self> {
        match s {
            "diagnostic" => Some(Self::Diagnostic),
            "metric" => Some(Self::Metric),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrParsedDiagnosticsFile {
    pub timestamp_secs: i64,
    pub kind: ShBrDiagnosticsKind,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrDiagnosticsFileEntry {
    pub file_name: String,
    pub timestamp_secs: i64,
    pub kind: ShBrDiagnosticsKind,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrDiagnosticsExportInput {
    pub file_name: String,
    pub kind: ShBrDiagnosticsKind,
    pub payload_bytes: Vec<u8>,
}

/// Formats UTC Unix timestamp seconds as `yyyy-MM-dd'T'HH-mm-ss'Z'`.
#[uniffi::export]
pub fn sh_br_diag_format_timestamp(unix_secs: i64) -> String {
    let (y, mo, d, h, mi, s) = unix_secs_to_civil(unix_secs);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}-{mi:02}-{s:02}Z")
}

#[uniffi::export]
pub fn sh_br_diag_file_name(unix_secs: i64, kind: ShBrDiagnosticsKind, sequence: i64) -> String {
    let stamp = sh_br_diag_format_timestamp(unix_secs);
    if sequence > 1 {
        format!("{stamp}-{}-{sequence}.json", kind.raw_value())
    } else {
        format!("{stamp}-{}.json", kind.raw_value())
    }
}

#[uniffi::export]
pub fn sh_br_diag_export_file_name(unix_secs: i64) -> String {
    format!(
        "vesper-diagnostics-{}.json",
        sh_br_diag_format_timestamp(unix_secs)
    )
}

fn parse_stamp(stamp: &str) -> Option<i64> {
    let b = stamp.as_bytes();
    if b.len() != STAMP_LENGTH {
        return None;
    }
    if b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b'-'
        || b[16] != b'-'
        || b[19] != b'Z'
    {
        return None;
    }
    let year: i64 = stamp[0..4].parse().ok()?;
    let month: u32 = stamp[5..7].parse().ok()?;
    let day: u32 = stamp[8..10].parse().ok()?;
    let hour: u32 = stamp[11..13].parse().ok()?;
    let minute: u32 = stamp[14..16].parse().ok()?;
    let second: u32 = stamp[17..19].parse().ok()?;
    civil_to_unix_secs(year, month, day, hour, minute, second)
}

#[uniffi::export]
pub fn sh_br_diag_parse_file_name(name: String) -> Option<ShBrParsedDiagnosticsFile> {
    parse_file_name_str(&name)
}

fn parse_file_name_str(name: &str) -> Option<ShBrParsedDiagnosticsFile> {
    let base = name.strip_suffix(".json")?;
    if base.len() <= STAMP_LENGTH + 1 || !base.is_ascii() {
        return None;
    }
    let timestamp_secs = parse_stamp(&base[..STAMP_LENGTH])?;
    if base.as_bytes()[STAMP_LENGTH] != b'-' {
        return None;
    }
    let rest = &base[STAMP_LENGTH + 1..];
    let parts: Vec<&str> = rest.split('-').filter(|s| !s.is_empty()).collect();
    let kind = ShBrDiagnosticsKind::from_raw(parts.first()?)?;
    let valid_parts = match parts.len() {
        1 => true,
        2 => parts[1].parse::<i64>().is_ok_and(|n| n > 1),
        _ => false,
    };
    if !valid_parts {
        return None;
    }
    Some(ShBrParsedDiagnosticsFile {
        timestamp_secs,
        kind,
    })
}

/// Filters valid diagnostics file names and sorts newest-first by `(timestamp_secs, file_name)`.
#[uniffi::export]
pub fn sh_br_diag_sort_reports(file_names: Vec<String>) -> Vec<ShBrDiagnosticsFileEntry> {
    let mut entries: Vec<ShBrDiagnosticsFileEntry> = file_names
        .into_iter()
        .filter_map(|file_name| {
            let parsed = parse_file_name_str(&file_name)?;
            Some(ShBrDiagnosticsFileEntry {
                file_name,
                timestamp_secs: parsed.timestamp_secs,
                kind: parsed.kind,
            })
        })
        .collect();
    entries.sort_by(|a, b| {
        b.timestamp_secs
            .cmp(&a.timestamp_secs)
            .then_with(|| b.file_name.cmp(&a.file_name))
    });
    entries
}

/// Picks the next available file name (adding `-2`, `-3`, ... when colliding within the same second).
#[uniffi::export]
pub fn sh_br_diag_next_file_name(
    existing_names: Vec<String>,
    unix_secs: i64,
    kind: ShBrDiagnosticsKind,
) -> String {
    let taken: HashSet<String> = existing_names.into_iter().collect();
    let mut seq = 1i64;
    loop {
        let candidate = sh_br_diag_file_name(unix_secs, kind, seq);
        if !taken.contains(&candidate) {
            return candidate;
        }
        seq += 1;
    }
}

/// Returns the file names to delete because they exceed `max_files` or are older than `max_age_secs`.
#[uniffi::export]
pub fn sh_br_diag_files_to_prune(
    file_names: Vec<String>,
    now_secs: f64,
    max_files: i64,
    max_age_secs: f64,
) -> Vec<String> {
    let sorted = sh_br_diag_sort_reports(file_names);
    let cutoff = now_secs - max_age_secs;
    let max_keep = max_files.max(0) as usize;
    sorted
        .into_iter()
        .enumerate()
        .filter(|(idx, entry)| *idx >= max_keep || (entry.timestamp_secs as f64) < cutoff)
        .map(|(_, entry)| entry.file_name)
        .collect()
}

/// Builds the pretty-printed, sorted-key JSON export archive array.
#[uniffi::export]
pub fn sh_br_diag_build_export_json(
    entries: Vec<ShBrDiagnosticsExportInput>,
) -> Result<Vec<u8>, ShBrError> {
    let mut arr = Vec::with_capacity(entries.len());
    for entry in entries {
        let payload = match serde_json::from_slice::<Value>(&entry.payload_bytes) {
            Ok(v) => sort_json_keys(v),
            Err(_) => Value::String(String::from_utf8_lossy(&entry.payload_bytes).into_owned()),
        };
        let mut obj = BTreeMap::new();
        obj.insert("file".to_string(), Value::String(entry.file_name));
        obj.insert(
            "kind".to_string(),
            Value::String(entry.kind.raw_value().to_string()),
        );
        obj.insert("payload".to_string(), payload);
        arr.push(serde_json::to_value(obj).map_err(|e| ShBrError::Malformed {
            message: format!("failed to build export entry: {e}"),
        })?);
    }
    serde_json::to_vec_pretty(&arr).map_err(|e| ShBrError::Malformed {
        message: format!("failed to encode export JSON: {e}"),
    })
}

fn sort_json_keys(val: Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut sorted: BTreeMap<String, Value> = BTreeMap::new();
            for (k, v) in map {
                sorted.insert(k, sort_json_keys(v));
            }
            let mut out = serde_json::Map::new();
            for (k, v) in sorted {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(sort_json_keys).collect()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: i64 = 1_796_465_472; // 2026-12-05T10:11:12Z

    #[test]
    fn file_name_formatting_and_parsing() {
        assert_eq!(
            sh_br_diag_file_name(BASE, ShBrDiagnosticsKind::Diagnostic, 1),
            "2026-12-05T10-11-12Z-diagnostic.json"
        );
        assert_eq!(
            sh_br_diag_file_name(BASE, ShBrDiagnosticsKind::Metric, 3),
            "2026-12-05T10-11-12Z-metric-3.json"
        );
        assert_eq!(
            sh_br_diag_export_file_name(BASE),
            "vesper-diagnostics-2026-12-05T10-11-12Z.json"
        );
        assert_eq!(
            sh_br_diag_parse_file_name("2026-12-05T10-11-12Z-metric-2.json".into()),
            Some(ShBrParsedDiagnosticsFile {
                timestamp_secs: BASE,
                kind: ShBrDiagnosticsKind::Metric,
            })
        );
        for bad in [
            "notes.json",
            "2026-12-05T10-11-12Z-crash.json",
            "2026-12-05T10-11-12Z-metric.txt",
            "2026-12-05T10-11-12Z-metric-x.json",
            "2026-12-05T10-11-12Z-metric-1.json",
            "vesper-diagnostics-2026-12-05T10-11-12Z.json",
            ".DS_Store",
        ] {
            assert_eq!(sh_br_diag_parse_file_name(bad.into()), None, "{bad}");
        }
    }

    #[test]
    fn next_name_sort_prune_and_export() {
        let first = sh_br_diag_file_name(BASE, ShBrDiagnosticsKind::Diagnostic, 1);
        let second =
            sh_br_diag_next_file_name(vec![first.clone()], BASE, ShBrDiagnosticsKind::Diagnostic);
        assert_eq!(second, "2026-12-05T10-11-12Z-diagnostic-2.json");

        let names: Vec<String> = (0..5)
            .map(|n| sh_br_diag_file_name(BASE + n, ShBrDiagnosticsKind::Diagnostic, 1))
            .collect();
        let pruned = sh_br_diag_files_to_prune(names, (BASE + 4) as f64, 3, 86_400.0);
        assert_eq!(pruned.len(), 2);
        assert_eq!(pruned[0], "2026-12-05T10-11-13Z-diagnostic.json");
        assert_eq!(pruned[1], "2026-12-05T10-11-12Z-diagnostic.json");

        let exported = sh_br_diag_build_export_json(vec![
            ShBrDiagnosticsExportInput {
                file_name: "2026-12-05T10-11-13Z-metric.json".into(),
                kind: ShBrDiagnosticsKind::Metric,
                payload_bytes: b"not json".to_vec(),
            },
            ShBrDiagnosticsExportInput {
                file_name: "2026-12-05T10-11-12Z-diagnostic.json".into(),
                kind: ShBrDiagnosticsKind::Diagnostic,
                payload_bytes: br#"{"n":1}"#.to_vec(),
            },
        ])
        .unwrap();
        let parsed: Value = serde_json::from_slice(&exported).unwrap();
        let arr = parsed.as_array().unwrap();
        assert_eq!(arr[0]["payload"], "not json");
        assert_eq!(arr[1]["payload"]["n"], 1);
        assert_eq!(arr[1]["kind"], "diagnostic");
    }
}
