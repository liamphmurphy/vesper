//! Time Machine exclusions, scheduled export naming/pruning/due checks, app-state.json helpers,
//! and backup inspect/import CLI argument/environment/error parsing
//! (`Backups.swift`, `BackupExport.swift`, `BackupImport.swift`).

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value};

/// Data-directory folders Time Machine should skip (`vm/`, `images/`).
#[uniffi::export]
pub fn sh_set_backups_time_machine_targets(data_directory: String) -> Vec<String> {
    let base = if data_directory.len() > 1 {
        data_directory.strip_suffix('/').unwrap_or(&data_directory)
    } else {
        data_directory.as_str()
    };
    vec![format!("{base}/vm"), format!("{base}/images")]
}

/// Parses `tmutil isexcluded <path>` stdout.
#[uniffi::export]
pub fn sh_set_backups_parse_is_excluded(stdout: String) -> Option<bool> {
    static EXCL: OnceLock<Regex> = OnceLock::new();
    static INCL: OnceLock<Regex> = OnceLock::new();
    let excl = EXCL.get_or_init(|| Regex::new(r"(?m)^\s*\[Excluded\]").unwrap());
    let incl = INCL.get_or_init(|| Regex::new(r"(?m)^\s*\[Included\]").unwrap());
    if excl.is_match(&stdout) {
        Some(true)
    } else if incl.is_match(&stdout) {
        Some(false)
    } else {
        None
    }
}

/// Formats `"vesper-export-YYYY-MM-DD-HHMM.zip"` (or `.vesper.enc` when encrypted).
#[uniffi::export]
pub fn sh_set_backups_export_file_name(
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    encrypted: bool,
) -> String {
    let ext = if encrypted { "vesper.enc" } else { "zip" };
    format!("vesper-export-{year:04}-{month:02}-{day:02}-{hour:02}{minute:02}.{ext}")
}

fn canonical_export_name(name: &str) -> Option<&str> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"^vesper-export-(\d{4})-(\d{2})-(\d{2})-(\d{4})\.(zip|vesper\.enc)$").unwrap()
    });
    let stripped = if let Some(rest) = name
        .strip_prefix('.')
        .and_then(|s| s.strip_suffix(".icloud"))
    {
        rest
    } else {
        name
    };
    if re.is_match(stripped) {
        Some(stripped)
    } else {
        None
    }
}

/// Returns export filenames to prune so only the newest `keep` (min 1) remain.
#[uniffi::export]
pub fn sh_set_backups_exports_to_prune(names: Vec<String>, keep: i64) -> Vec<String> {
    let mut ours: Vec<(String, String)> = names
        .into_iter()
        .filter_map(|actual| {
            let canonical = canonical_export_name(&actual)?.to_string();
            Some((canonical, actual))
        })
        .collect();
    ours.sort_by(|a, b| {
        if a.0 != b.0 {
            b.0.cmp(&a.0)
        } else {
            b.1.cmp(&a.1)
        }
    });
    let keep_n = keep.max(1) as usize;
    ours.into_iter()
        .skip(keep_n)
        .map(|(_, actual)| actual)
        .collect()
}

/// Returns true when a scheduled export is due (times in milliseconds since epoch).
#[uniffi::export]
pub fn sh_set_backups_is_export_due(last_at: Option<f64>, now: f64, every_hours: i64) -> bool {
    let Some(last) = last_at else {
        return true;
    };
    if !last.is_finite() || last == 0.0 || last > now {
        return true;
    }
    now - last >= (every_hours as f64) * 60.0 * 60.0 * 1000.0
}

/// Detects whether an export HTTP response is encrypted from headers.
#[uniffi::export]
pub fn sh_set_backups_response_is_encrypted(
    encrypted_header: Option<String>,
    content_disposition: Option<String>,
) -> bool {
    if let Some(hdr) = encrypted_header
        && hdr.trim().eq_ignore_ascii_case("true")
    {
        return true;
    }
    if let Some(cd) = content_disposition
        && cd.to_lowercase().contains(".vesper.enc")
    {
        return true;
    }
    false
}

/// Extracts a finite numeric millisecond timestamp for `key` from an `app-state.json` string.
#[uniffi::export]
pub fn sh_set_app_state_millis_json(json: String, key: String) -> Option<f64> {
    let val: Value = serde_json::from_str(&json).ok()?;
    let v = val.as_object()?.get(&key)?;
    let n = v.as_f64()?;
    if n.is_finite() { Some(n) } else { None }
}

/// Pretty-prints a sorted-key JSON object with trailing newline for `app-state.json`.
#[uniffi::export]
pub fn sh_set_app_state_format_json(json: String) -> Option<String> {
    let val: Value = serde_json::from_str(&json).ok()?;
    fn sort_val(v: Value) -> Value {
        match v {
            Value::Object(m) => {
                let mut sorted = BTreeMap::new();
                for (k, val) in m {
                    sorted.insert(k, sort_val(val));
                }
                let mut out = Map::new();
                for (k, val) in sorted {
                    out.insert(k, val);
                }
                Value::Object(out)
            }
            Value::Array(a) => Value::Array(a.into_iter().map(sort_val).collect()),
            other => other,
        }
    }
    let mut s = serde_json::to_string_pretty(&sort_val(val)).ok()?;
    s.push('\n');
    Some(s)
}

/// Builds CLI arguments for `vesper app-import -inspect <archive>`.
#[uniffi::export]
pub fn sh_set_backup_import_inspect_args(archive: String) -> Vec<String> {
    vec!["app-import".into(), "-inspect".into(), archive]
}

/// Builds CLI arguments for `vesper app-import -data-dir <dir> [-drop-secrets] <archive>`.
#[uniffi::export]
pub fn sh_set_backup_import_args(
    data_directory: String,
    archive: String,
    drop_secrets: bool,
) -> Vec<String> {
    let mut args = vec!["app-import".into(), "-data-dir".into(), data_directory];
    if drop_secrets {
        args.push("-drop-secrets".into());
    }
    args.push(archive);
    args
}

/// Builds the environment for `vesper app-import -inspect`.
#[uniffi::export(default(backup_password = None))]
pub fn sh_set_backup_import_inspect_env(
    mut base: HashMap<String, String>,
    current_key: Option<String>,
    backup_password: Option<String>,
) -> HashMap<String, String> {
    base.insert(
        "SECRETS_KEY".into(),
        current_key
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_string(),
    );
    if let Some(pw) = backup_password.filter(|s| !s.is_empty()) {
        base.insert("VESPER_BACKUP_PASSWORD".into(), pw);
    } else {
        base.remove("VESPER_BACKUP_PASSWORD");
    }
    base
}

/// Builds the environment for `vesper app-import`.
#[uniffi::export(default(backup_password = None))]
pub fn sh_set_backup_import_env(
    mut base: HashMap<String, String>,
    postgres_bin_dir: String,
    secrets_key: Option<String>,
    drop_secrets: bool,
    backup_password: Option<String>,
) -> HashMap<String, String> {
    base.insert("VESPER_POSTGRES_BIN_DIR".into(), postgres_bin_dir);
    base.insert(
        "SECRETS_KEY".into(),
        if drop_secrets {
            String::new()
        } else {
            secrets_key
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .to_string()
        },
    );
    base.remove("VESPER_NO_SIGNIN");
    if let Some(pw) = backup_password.filter(|s| !s.is_empty()) {
        base.insert("VESPER_BACKUP_PASSWORD".into(), pw);
    } else {
        base.remove("VESPER_BACKUP_PASSWORD");
    }
    base
}

/// Extracts a CLI error message from JSON log lines (`err` or `error`), else stderr, else fallback.
#[uniffi::export]
pub fn sh_set_backup_import_extract_cli_error(
    stdout: String,
    stderr: String,
    fallback: String,
) -> String {
    let combined = format!("{stdout}\n{stderr}");
    for line in combined.lines() {
        let t = line.trim();
        if !t.starts_with('{') {
            continue;
        }
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(t) {
            if let Some(e) = obj
                .get("err")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                return e.to_string();
            }
            if let Some(e) = obj
                .get("error")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                return e.to_string();
            }
        }
    }
    let err = stderr.trim();
    if err.is_empty() {
        fallback
    } else {
        err.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_machine_export_naming_pruning_and_due() {
        assert_eq!(
            sh_set_backups_time_machine_targets("/Users/l/Vesper/".into()),
            vec!["/Users/l/Vesper/vm", "/Users/l/Vesper/images"]
        );
        assert_eq!(
            sh_set_backups_parse_is_excluded("[Excluded]    /a/vm\n".into()),
            Some(true)
        );
        assert_eq!(
            sh_set_backups_parse_is_excluded("[Included]    /a/vm\n".into()),
            Some(false)
        );
        assert_eq!(
            sh_set_backups_export_file_name(2026, 1, 2, 3, 4, false),
            "vesper-export-2026-01-02-0304.zip"
        );
        assert_eq!(
            sh_set_backups_export_file_name(2026, 1, 2, 3, 4, true),
            "vesper-export-2026-01-02-0304.vesper.enc"
        );

        let icloud = vec![
            "vesper-export-2026-11-15-0900.zip".into(),
            ".vesper-export-2026-11-17-0900.zip.icloud".into(),
            ".vesper-export-2026-11-14-0900.zip.icloud".into(),
            "vesper-export-2026-11-16-0900.zip".into(),
            ".notes.txt.icloud".into(),
            ".vesper-export-latest.zip.icloud".into(),
            ".vesper-export-2026-11-17-0900.zip".into(),
            "vesper-export-2026-11-17-0900.zip.icloud".into(),
        ];
        assert_eq!(
            sh_set_backups_exports_to_prune(icloud, 2),
            vec![
                "vesper-export-2026-11-15-0900.zip",
                ".vesper-export-2026-11-14-0900.zip.icloud"
            ]
        );

        let h = 3_600_000.0;
        assert!(sh_set_backups_is_export_due(None, 10.0 * h, 24));
        assert!(!sh_set_backups_is_export_due(Some(1.0 * h), 10.0 * h, 24));
        assert!(sh_set_backups_is_export_due(Some(1.0 * h), 26.0 * h, 24));
        assert!(sh_set_backups_is_export_due(Some(50.0 * h), 10.0 * h, 24));
    }

    #[test]
    fn backup_import_args_env_and_cli_error() {
        assert_eq!(
            sh_set_backup_import_args("/data".into(), "/b.zip".into(), true),
            vec![
                "app-import",
                "-data-dir",
                "/data",
                "-drop-secrets",
                "/b.zip"
            ]
        );
        let env = sh_set_backup_import_env(
            HashMap::from([("VESPER_NO_SIGNIN".into(), "1".into())]),
            "/pg/bin".into(),
            Some("  key123  ".into()),
            false,
            Some("pw".into()),
        );
        assert_eq!(env["SECRETS_KEY"], "key123");
        assert_eq!(env["VESPER_BACKUP_PASSWORD"], "pw");
        assert!(!env.contains_key("VESPER_NO_SIGNIN"));

        let err = sh_set_backup_import_extract_cli_error(
            r#"{"level":"error","err":"bad password"}"#.into(),
            "raw stderr".into(),
            "fallback".into(),
        );
        assert_eq!(err, "bad password");
        assert!(sh_set_backups_response_is_encrypted(
            Some(" true ".into()),
            None
        ));
        assert!(sh_set_backups_response_is_encrypted(
            None,
            Some("attachment; filename=\"a.vesper.enc\"".into())
        ));
    }
}
