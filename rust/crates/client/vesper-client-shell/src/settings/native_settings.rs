//! Native app settings validation, normalization, legacy migration, and JSON patch merging
//! (`NativeSettings.swift`).

use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use super::palette_tokens::{ShSetAppearancePreference, normalize_appearance_value};

pub const NOTIFICATION_KINDS: &[&str] = &[
    "approval",
    "question",
    "blocked",
    "stalled",
    "pr_ci_failed",
    "pr_review_comments",
    "mockup",
    "planning",
    "review",
    "workflow_gate",
    "connector_approval",
    "secret_approval",
    "vm_dep_approval",
    "scheduled",
    "merged",
    "pr_approved",
];

/// Additional legacy inbox kinds can be muted when they need attention.
/// Keep the list of kinds that also trigger unsolicited alerts unchanged.
pub fn notification_preference_kinds() -> impl Iterator<Item = &'static str> {
    NOTIFICATION_KINDS.iter().copied().chain([
        "run_failed",
        "run_completed",
        "plan_failed",
        "plan_finished",
        "wiki",
    ])
}

pub const TOUCH_ID_SCOPES: &[&str] = &[
    "run_approvals",
    "push_requests",
    "connector_approvals",
    "secret_approvals",
    "vm_capabilities",
];

pub const DEFAULT_QUICK_CAPTURE_SHORTCUT: &str = "Alt+Shift+Space";
pub const DEFAULT_SCREENSHOT_SHORTCUT: &str = "Alt+Shift+S";
pub const DEFAULT_SHOW_HIDE_SHORTCUT: &str = "Alt+Shift+V";
pub const DEFAULT_UPDATE_FEED_URL: &str =
    "https://api.github.com/repos/liamphmurphy/vesper/releases/latest";

#[uniffi::export]
pub fn sh_set_notification_kinds_all() -> Vec<String> {
    notification_preference_kinds().map(str::to_owned).collect()
}

/// Validates a 24-hour clock string `"HH:MM"` (`00:00`..=`23:59`).
#[uniffi::export]
pub fn sh_set_is_valid_clock_time(value: String) -> bool {
    is_valid_clock_time_str(&value)
}

pub(crate) fn is_valid_clock_time_str(s: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^([01][0-9]|2[0-3]):([0-5][0-9])$").unwrap());
    re.is_match(s)
}

/// Validates an app name for `open -a`: letters, digits, spaces, and limited punctuation (1..=64 chars).
#[uniffi::export]
pub fn sh_set_is_valid_app_name(value: String) -> bool {
    is_valid_app_name_str(&value)
}

fn is_valid_app_name_str(s: &str) -> bool {
    if s.is_empty() || s.trim_matches(' ') != s || s.trim() != s {
        return false;
    }
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^[\p{L}\p{N} ._&+()'-]{1,64}$").unwrap());
    re.is_match(s)
}

/// Validates a terminal command (program + plain arguments, no shell metacharacters, <=100 UTF-16 units).
#[uniffi::export]
pub fn sh_set_is_valid_terminal_command(value: String) -> bool {
    is_valid_terminal_command_str(&value)
}

fn is_valid_terminal_command_str(s: &str) -> bool {
    if s.encode_utf16().count() > 100 {
        return false;
    }
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9._/=+-]+( [A-Za-z0-9._/=+-]+)*$").unwrap());
    re.is_match(s)
}

/// Normalizes an absolute folder path, or `""` for none.
#[uniffi::export]
pub fn sh_set_normalize_folder(value: String, fallback: String) -> String {
    normalize_folder_str(&value, &fallback)
}

fn normalize_folder_str(s: &str, fallback: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    if !s.starts_with('/')
        || s.encode_utf16().count() > 1024
        || s.chars().any(|c| (c as u32) <= 0x1f)
    {
        return fallback.to_string();
    }
    let trimmed = s.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Normalizes an absolute CA certificate file path (no colons).
#[uniffi::export]
pub fn sh_set_normalize_ca_file_path(value: String) -> Option<String> {
    normalize_ca_file_path_str(&value)
}

fn normalize_ca_file_path_str(s: &str) -> Option<String> {
    if s.is_empty() || s.contains(':') {
        return None;
    }
    let normalized = normalize_folder_str(s, "");
    if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    }
}

/// Normalizes a list of absolute CA certificate file paths, deduplicating in order (max 32).
#[uniffi::export]
pub fn sh_set_normalize_ca_file_paths(values: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for item in values {
        let Some(path) = normalize_ca_file_path_str(&item) else {
            continue;
        };
        if !out.contains(&path) {
            out.push(path);
            if out.len() >= 32 {
                break;
            }
        }
    }
    out
}

/// Only `https` feeds (or `http` on `localhost`/`127.0.0.1`) are accepted.
#[uniffi::export]
pub fn sh_set_normalize_feed_url(value: String, fallback: String) -> String {
    normalize_feed_url_str(&value, &fallback)
}

fn normalize_feed_url_str(raw: &str, fallback: &str) -> String {
    let s = raw.trim();
    if s.is_empty() || s.chars().any(|c| c.is_whitespace() || (c as u32) <= 0x1f) {
        return fallback.to_string();
    }
    let Some(sep) = s.find("://") else {
        return fallback.to_string();
    };
    let scheme = s[..sep].to_ascii_lowercase();
    let after_scheme = &s[sep + 3..];
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    if authority.is_empty() {
        return fallback.to_string();
    }
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, hp)| hp)
        .unwrap_or(authority);
    let host = if let Some(stripped) = host_port.strip_prefix('[') {
        match stripped.find(']') {
            Some(close) => &stripped[..close],
            None => return fallback.to_string(),
        }
    } else {
        host_port.split(':').next().unwrap_or("")
    }
    .to_ascii_lowercase();
    if host.is_empty() {
        return fallback.to_string();
    }
    let loopback = host == "localhost" || host == "127.0.0.1";
    if scheme == "https" || (scheme == "http" && loopback) {
        s.to_string()
    } else {
        fallback.to_string()
    }
}

fn default_native_value() -> Value {
    let mut kinds = Map::new();
    for k in notification_preference_kinds() {
        kinds.insert(k.to_string(), Value::Bool(true));
    }
    let mut scopes = Map::new();
    for s in TOUCH_ID_SCOPES {
        scopes.insert((*s).to_string(), Value::Bool(true));
    }
    json!({
        "tray": {
            "enabled": true,
            "onLastWindowClose": "dock",
            "showCount": true
        },
        "login": {
            "openAtLogin": false,
            "startHidden": true
        },
        "notifications": {
            "enabled": true,
            "kinds": kinds,
            "actions": true,
            "groupByWork": true,
            "runFinished": true,
            "sound": true,
            "quietHours": {
                "enabled": false,
                "start": "22:00",
                "end": "08:00"
            }
        },
        "quickCapture": {
            "enabled": false,
            "shortcut": DEFAULT_QUICK_CAPTURE_SHORTCUT
        },
        "screenshot": {
            "enabled": false,
            "shortcut": DEFAULT_SCREENSHOT_SHORTCUT
        },
        "showHide": {
            "enabled": false,
            "shortcut": DEFAULT_SHOW_HIDE_SHORTCUT
        },
        "dock": {
            "menu": true,
            "progress": true
        },
        "backups": {
            "excludeFromTimeMachine": true,
            "export": {
                "enabled": false,
                "folder": "",
                "everyHours": 24,
                "keep": 7
            }
        },
        "workspaces": {
            "terminalApp": "Terminal",
            "editor": {
                "kind": "terminal",
                "command": "nvim",
                "app": "Visual Studio Code"
            }
        },
        "deepLinks": {
            "enabled": true,
            "openGitHubPRsInWorkbench": true
        },
        "power": {
            "preventSleepWhileRunning": true,
            "onSleep": "keep",
            "warnOnBattery": true,
            "confirmQuitWithActiveRuns": true,
            "easeOffWhenHot": true
        },
        "stack": {
            "autoRestart": true,
            "minFreeDiskGb": 10,
            "runnerSlots": 2,
            "vmMemoryGb": 0,
            "extraCaFiles": [],
            "companionEnabled": false,
            "companionPort": 8443
        },
        "files": {
            "dockDrop": true
        },
        "touchId": {
            "enabled": false,
            "scopes": scopes
        },
        "updates": {
            "checkEnabled": false,
            "feedUrl": DEFAULT_UPDATE_FEED_URL
        },
        "tabs": {
            "layout": "separate"
        }
    })
}

fn empty_map() -> &'static Map<String, Value> {
    static EMPTY: OnceLock<Map<String, Value>> = OnceLock::new();
    EMPTY.get_or_init(Map::new)
}

fn obj_of(val: Option<&Value>) -> &Map<String, Value> {
    val.and_then(Value::as_object)
        .unwrap_or_else(|| empty_map())
}

fn bool_or(val: Option<&Value>, fallback: bool) -> bool {
    val.and_then(Value::as_bool).unwrap_or(fallback)
}

fn js_number(val: Option<&Value>) -> Option<f64> {
    match val? {
        Value::Null => Some(0.0),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                Some(0.0)
            } else {
                t.parse::<f64>().ok()
            }
        }
        _ => None,
    }
}

fn int_in(val: Option<&Value>, lo: i64, hi: i64, fallback: i64) -> i64 {
    let Some(n) = js_number(val) else {
        return fallback;
    };
    if n.is_finite() && n == n.round() && n >= (lo as f64) && n <= (hi as f64) {
        n as i64
    } else {
        fallback
    }
}

fn bool_map(
    keys: impl Iterator<Item = &'static str>,
    val: Option<&Value>,
    fallback: &Map<String, Value>,
) -> Map<String, Value> {
    let src = obj_of(val);
    let mut out = Map::new();
    for k in keys {
        let fb = fallback.get(k).and_then(Value::as_bool).unwrap_or(true);
        out.insert(k.to_string(), Value::Bool(bool_or(src.get(k), fb)));
    }
    out
}

fn shortcut_string(val: Option<&Value>, fallback: &str) -> String {
    match val.and_then(Value::as_str).map(str::trim) {
        Some(s) if !s.is_empty() => s.chars().take(64).collect(),
        _ => fallback.to_string(),
    }
}

fn one_of<'a>(val: Option<&'a Value>, allowed: &[&str], fallback: &'a str) -> String {
    if let Some(s) = val.and_then(Value::as_str)
        && allowed.contains(&s)
    {
        return s.to_string();
    }
    fallback.to_string()
}

fn str_from(map: &Map<String, Value>, key: &str, default: &str) -> String {
    map.get(key)
        .and_then(Value::as_str)
        .unwrap_or(default)
        .to_string()
}

fn i64_from(map: &Map<String, Value>, key: &str, default: i64) -> i64 {
    map.get(key).and_then(Value::as_i64).unwrap_or(default)
}

fn bool_from(map: &Map<String, Value>, key: &str, default: bool) -> bool {
    map.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn appearance_to_value(pref: &ShSetAppearancePreference) -> Value {
    json!({
        "mode": pref.mode,
        "palette": pref.palette,
        "textSize": pref.text_size,
        "contentTextScale": pref.content_text_scale,
        "chatAvatarSize": pref.chat_avatar_size,
        "custom": {
            "base": pref.custom.base,
            "dark": pref.custom.dark,
            "light": pref.custom.light,
        }
    })
}

fn appearance_from_value(val: &Value) -> ShSetAppearancePreference {
    normalize_appearance_value(val, &ShSetAppearancePreference::default())
}

pub(crate) fn normalize_native_value(raw: &Value, base_val: &Value) -> Value {
    let src = obj_of(Some(raw));
    let base = obj_of(Some(base_val));

    let tray = obj_of(src.get("tray"));
    let b_tray = obj_of(base.get("tray"));
    let login = obj_of(src.get("login"));
    let b_login = obj_of(base.get("login"));
    let notif = obj_of(src.get("notifications"));
    let b_notif = obj_of(base.get("notifications"));
    let quiet = obj_of(notif.get("quietHours"));
    let b_quiet = obj_of(b_notif.get("quietHours"));
    let qc = obj_of(src.get("quickCapture"));
    let b_qc = obj_of(base.get("quickCapture"));
    let shot = obj_of(src.get("screenshot"));
    let b_shot = obj_of(base.get("screenshot"));
    let show_hide = obj_of(src.get("showHide"));
    let b_show_hide = obj_of(base.get("showHide"));
    let dock = obj_of(src.get("dock"));
    let b_dock = obj_of(base.get("dock"));
    let backups = obj_of(src.get("backups"));
    let b_backups = obj_of(base.get("backups"));
    let exp = obj_of(backups.get("export"));
    let b_exp = obj_of(b_backups.get("export"));
    let wsp = obj_of(src.get("workspaces"));
    let b_wsp = obj_of(base.get("workspaces"));
    let editor = obj_of(wsp.get("editor"));
    let b_editor = obj_of(b_wsp.get("editor"));
    let deep = obj_of(src.get("deepLinks"));
    let b_deep = obj_of(base.get("deepLinks"));
    let power = obj_of(src.get("power"));
    let b_power = obj_of(base.get("power"));
    let stack = obj_of(src.get("stack"));
    let b_stack = obj_of(base.get("stack"));
    let files = obj_of(src.get("files"));
    let b_files = obj_of(base.get("files"));
    let touch = obj_of(src.get("touchId"));
    let b_touch = obj_of(base.get("touchId"));
    let updates = obj_of(src.get("updates"));
    let b_updates = obj_of(base.get("updates"));
    let tabs = obj_of(src.get("tabs"));
    let b_tabs = obj_of(base.get("tabs"));

    let b_quiet_start = str_from(b_quiet, "start", "22:00");
    let b_quiet_end = str_from(b_quiet, "end", "08:00");
    let quiet_start = match quiet.get("start").and_then(Value::as_str) {
        Some(s) if is_valid_clock_time_str(s) => s.to_string(),
        _ => b_quiet_start,
    };
    let quiet_end = match quiet.get("end").and_then(Value::as_str) {
        Some(s) if is_valid_clock_time_str(s) => s.to_string(),
        _ => b_quiet_end,
    };

    let b_exp_folder = str_from(b_exp, "folder", "");
    let exp_folder = match exp.get("folder").and_then(Value::as_str) {
        Some(s) => normalize_folder_str(s, &b_exp_folder),
        None => b_exp_folder,
    };

    let b_term_app = str_from(b_wsp, "terminalApp", "Terminal");
    let term_app = match wsp.get("terminalApp").and_then(Value::as_str) {
        Some(s) if is_valid_app_name_str(s) => s.to_string(),
        _ => b_term_app,
    };
    let b_ed_cmd = str_from(b_editor, "command", "nvim");
    let ed_cmd = match editor.get("command").and_then(Value::as_str) {
        Some(s) if is_valid_terminal_command_str(s) => s.to_string(),
        _ => b_ed_cmd,
    };
    let b_ed_app = str_from(b_editor, "app", "Visual Studio Code");
    let ed_app = match editor.get("app").and_then(Value::as_str) {
        Some(s) if is_valid_app_name_str(s) => s.to_string(),
        _ => b_ed_app,
    };

    let b_min_disk = i64_from(b_stack, "minFreeDiskGb", 10);
    let min_disk = match js_number(stack.get("minFreeDiskGb")) {
        Some(n) if n.is_finite() && (1.0..=1000.0).contains(&n) => n.round() as i64,
        _ => b_min_disk,
    };

    // 0 is "automatic" (the app sizes it from host RAM); otherwise 4–128 GB.
    let vm_memory_gb = match int_in(stack.get("vmMemoryGb"), 0, 128, -1) {
        n @ (0 | 4..=128) => n,
        _ => i64_from(b_stack, "vmMemoryGb", 0),
    };

    let b_ca_files: Vec<String> = b_stack
        .get("extraCaFiles")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let ca_files: Vec<String> = if let Some(list_val) = stack.get("extraCaFiles") {
        if let Some(arr) = list_val.as_array() {
            let mut out = Vec::new();
            for item in arr {
                if let Some(s) = item.as_str()
                    && let Some(path) = normalize_ca_file_path_str(s)
                    && !out.contains(&path)
                {
                    out.push(path);
                    if out.len() >= 32 {
                        break;
                    }
                }
            }
            out
        } else {
            b_ca_files
        }
    } else if let Some(legacy) = stack.get("extraCaFile") {
        if let Some(s) = legacy.as_str() {
            if s.is_empty() {
                vec![]
            } else if let Some(path) = normalize_ca_file_path_str(s) {
                vec![path]
            } else {
                b_ca_files
            }
        } else {
            b_ca_files
        }
    } else {
        b_ca_files
    };

    let b_feed = str_from(b_updates, "feedUrl", DEFAULT_UPDATE_FEED_URL);
    let feed_url = match updates.get("feedUrl").and_then(Value::as_str) {
        Some(s) => normalize_feed_url_str(s, &b_feed),
        None => b_feed,
    };

    let mut out = json!({
        "tray": {
            "enabled": bool_or(tray.get("enabled"), bool_from(b_tray, "enabled", true)),
            "onLastWindowClose": one_of(
                tray.get("onLastWindowClose"),
                &["dock", "menuBar", "quit"],
                &str_from(b_tray, "onLastWindowClose", "dock")
            ),
            "showCount": bool_or(tray.get("showCount"), bool_from(b_tray, "showCount", true)),
        },
        "login": {
            "openAtLogin": bool_or(login.get("openAtLogin"), bool_from(b_login, "openAtLogin", false)),
            "startHidden": bool_or(login.get("startHidden"), bool_from(b_login, "startHidden", true)),
        },
        "notifications": {
            "enabled": bool_or(notif.get("enabled"), bool_from(b_notif, "enabled", true)),
            "kinds": bool_map(notification_preference_kinds(), notif.get("kinds"), obj_of(b_notif.get("kinds"))),
            "actions": bool_or(notif.get("actions"), bool_from(b_notif, "actions", true)),
            "groupByWork": bool_or(notif.get("groupByWork"), bool_from(b_notif, "groupByWork", true)),
            "runFinished": bool_or(notif.get("runFinished"), bool_from(b_notif, "runFinished", true)),
            "sound": bool_or(notif.get("sound"), bool_from(b_notif, "sound", true)),
            "quietHours": {
                "enabled": bool_or(quiet.get("enabled"), bool_from(b_quiet, "enabled", false)),
                "start": quiet_start,
                "end": quiet_end,
            }
        },
        "quickCapture": {
            "enabled": bool_or(qc.get("enabled"), bool_from(b_qc, "enabled", false)),
            "shortcut": shortcut_string(qc.get("shortcut"), &str_from(b_qc, "shortcut", DEFAULT_QUICK_CAPTURE_SHORTCUT)),
        },
        "screenshot": {
            "enabled": bool_or(shot.get("enabled"), bool_from(b_shot, "enabled", false)),
            "shortcut": shortcut_string(shot.get("shortcut"), &str_from(b_shot, "shortcut", DEFAULT_SCREENSHOT_SHORTCUT)),
        },
        "showHide": {
            "enabled": bool_or(show_hide.get("enabled"), bool_from(b_show_hide, "enabled", false)),
            "shortcut": shortcut_string(show_hide.get("shortcut"), &str_from(b_show_hide, "shortcut", DEFAULT_SHOW_HIDE_SHORTCUT)),
        },
        "dock": {
            "menu": bool_or(dock.get("menu"), bool_from(b_dock, "menu", true)),
            "progress": bool_or(dock.get("progress"), bool_from(b_dock, "progress", true)),
        },
        "backups": {
            "excludeFromTimeMachine": bool_or(backups.get("excludeFromTimeMachine"), bool_from(b_backups, "excludeFromTimeMachine", true)),
            "export": {
                "enabled": bool_or(exp.get("enabled"), bool_from(b_exp, "enabled", false)),
                "folder": exp_folder,
                "everyHours": int_in(exp.get("everyHours"), 1, 24 * 7, i64_from(b_exp, "everyHours", 24)),
                "keep": int_in(exp.get("keep"), 1, 100, i64_from(b_exp, "keep", 7)),
            }
        },
        "workspaces": {
            "terminalApp": term_app,
            "editor": {
                "kind": one_of(editor.get("kind"), &["terminal", "app"], &str_from(b_editor, "kind", "terminal")),
                "command": ed_cmd,
                "app": ed_app,
            }
        },
        "deepLinks": {
            "enabled": bool_or(deep.get("enabled"), bool_from(b_deep, "enabled", true)),
            "openGitHubPRsInWorkbench": bool_or(deep.get("openGitHubPRsInWorkbench"), bool_from(b_deep, "openGitHubPRsInWorkbench", true)),
        },
        "power": {
            "preventSleepWhileRunning": bool_or(power.get("preventSleepWhileRunning"), bool_from(b_power, "preventSleepWhileRunning", true)),
            "onSleep": one_of(power.get("onSleep"), &["keep", "pause"], &str_from(b_power, "onSleep", "keep")),
            "warnOnBattery": bool_or(power.get("warnOnBattery"), bool_from(b_power, "warnOnBattery", true)),
            "confirmQuitWithActiveRuns": bool_or(power.get("confirmQuitWithActiveRuns"), bool_from(b_power, "confirmQuitWithActiveRuns", true)),
            "easeOffWhenHot": bool_or(power.get("easeOffWhenHot"), bool_from(b_power, "easeOffWhenHot", true)),
        },
        "stack": {
            "autoRestart": bool_or(stack.get("autoRestart"), bool_from(b_stack, "autoRestart", true)),
            "minFreeDiskGb": min_disk,
            "runnerSlots": int_in(stack.get("runnerSlots"), 1, 32, i64_from(b_stack, "runnerSlots", 2)),
            "vmMemoryGb": vm_memory_gb,
            "extraCaFiles": ca_files,
            "companionEnabled": bool_or(stack.get("companionEnabled"), bool_from(b_stack, "companionEnabled", false)),
            "companionPort": int_in(stack.get("companionPort"), 1024, 65535, i64_from(b_stack, "companionPort", 8443)),
        },
        "files": {
            "dockDrop": bool_or(files.get("dockDrop"), bool_from(b_files, "dockDrop", true)),
        },
        "touchId": {
            "enabled": bool_or(touch.get("enabled"), bool_from(b_touch, "enabled", false)),
            "scopes": bool_map(TOUCH_ID_SCOPES.iter().copied(), touch.get("scopes"), obj_of(b_touch.get("scopes"))),
        },
        "updates": {
            "checkEnabled": bool_or(updates.get("checkEnabled"), bool_from(b_updates, "checkEnabled", false)),
            "feedUrl": feed_url,
        },
        "tabs": {
            "layout": one_of(tabs.get("layout"), &["separate", "compact"], &str_from(b_tabs, "layout", "separate")),
        }
    });

    if let Some(app_val) = src.get("appearance").filter(|v| v.is_object()) {
        let base_app = base
            .get("appearance")
            .filter(|v| v.is_object())
            .map(appearance_from_value)
            .unwrap_or_default();
        let normalized = normalize_appearance_value(app_val, &base_app);
        out.as_object_mut()
            .unwrap()
            .insert("appearance".into(), appearance_to_value(&normalized));
    } else if let Some(base_app_val) = base.get("appearance").filter(|v| v.is_object()) {
        out.as_object_mut()
            .unwrap()
            .insert("appearance".into(), base_app_val.clone());
    }

    out
}

fn deep_merge(
    base: &Map<String, Value>,
    patch: &Map<String, Value>,
    path: &[&str],
) -> Map<String, Value> {
    let mut out = base.clone();
    for (k, v) in patch {
        if matches!(k.as_str(), "__proto__" | "constructor" | "prototype") {
            continue;
        }
        if let Some(nested) = v.as_object() {
            let mut next_path = path.to_vec();
            next_path.push(k.as_str());
            if next_path == ["appearance", "custom", "dark"]
                || next_path == ["appearance", "custom", "light"]
            {
                out.insert(k.clone(), Value::Object(nested.clone()));
            } else {
                let existing = out
                    .get(k)
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                out.insert(
                    k.clone(),
                    Value::Object(deep_merge(&existing, nested, &next_path)),
                );
            }
        } else {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

/// Returns the default `NativeSettings` serialized as JSON.
#[uniffi::export]
pub fn sh_set_native_settings_defaults_json() -> String {
    serde_json::to_string(&default_native_value()).unwrap_or_else(|_| "{}".into())
}

/// Normalizes a partial or untrusted `NativeSettings` JSON string against `base_json` (or defaults).
#[uniffi::export]
pub fn sh_set_normalize_native_settings_json(
    raw_json: String,
    base_json: Option<String>,
) -> String {
    let base_val = base_json
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(default_native_value);
    let raw_val = serde_json::from_str::<Value>(&raw_json).unwrap_or(Value::Null);
    let normalized = normalize_native_value(&raw_val, &base_val);
    serde_json::to_string(&normalized).unwrap_or_else(|_| "{}".into())
}

/// Applies a partial JSON patch on top of `base_json`, deep-merging and re-normalizing.
#[uniffi::export]
pub fn sh_set_apply_native_settings_patch_json(base_json: String, patch_json: String) -> String {
    let base_val =
        serde_json::from_str::<Value>(&base_json).unwrap_or_else(|_| default_native_value());
    let patch_val = serde_json::from_str::<Value>(&patch_json).unwrap_or(Value::Null);
    let merged = Value::Object(deep_merge(
        obj_of(Some(&base_val)),
        obj_of(Some(&patch_val)),
        &[],
    ));
    let normalized = normalize_native_value(&merged, &base_val);
    serde_json::to_string(&normalized).unwrap_or_else(|_| "{}".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_repairs_hostile_or_partial_input() {
        let raw = json!({
            "tray": {"enabled": "yes", "onLastWindowClose": "menuBar"},
            "notifications": {
                "kinds": {"approval": false, "bogus": false},
                "quietHours": {"enabled": true, "start": "25:00", "end": "07:30"}
            },
            "quickCapture": {"shortcut": "   "},
            "power": {"onSleep": "hibernate"},
            "stack": {"minFreeDiskGb": -5, "vmMemoryGb": 2},
            "updates": {"feedUrl": "http://evil.example/latest"}
        });
        let out: Value = serde_json::from_str(&sh_set_normalize_native_settings_json(
            raw.to_string(),
            None,
        ))
        .unwrap();
        assert_eq!(out["tray"]["enabled"], true);
        assert_eq!(out["tray"]["onLastWindowClose"], "menuBar");
        assert_eq!(out["notifications"]["kinds"]["approval"], false);
        assert!(out["notifications"]["kinds"].get("bogus").is_none());
        assert_eq!(out["notifications"]["quietHours"]["enabled"], true);
        assert_eq!(out["notifications"]["quietHours"]["start"], "22:00");
        assert_eq!(out["notifications"]["quietHours"]["end"], "07:30");
        assert_eq!(out["quickCapture"]["shortcut"], "Alt+Shift+Space");
        assert_eq!(out["power"]["onSleep"], "keep");
        assert_eq!(out["stack"]["minFreeDiskGb"], 10);
        assert_eq!(out["stack"]["vmMemoryGb"], 0);
        assert_eq!(out["updates"]["feedUrl"], DEFAULT_UPDATE_FEED_URL);

        let local: Value = serde_json::from_str(&sh_set_normalize_native_settings_json(
            json!({"updates": {"feedUrl": "http://localhost:9/latest"}}).to_string(),
            None,
        ))
        .unwrap();
        assert_eq!(local["updates"]["feedUrl"], "http://localhost:9/latest");
    }

    #[test]
    fn vm_memory_is_automatic_or_4_to_128_gb() {
        let norm = |stack: Value| -> Value {
            let out: Value = serde_json::from_str(&sh_set_normalize_native_settings_json(
                json!({ "stack": stack }).to_string(),
                None,
            ))
            .unwrap();
            out["stack"]["vmMemoryGb"].clone()
        };
        assert_eq!(norm(json!({})), 0);
        assert_eq!(norm(json!({"vmMemoryGb": 16})), 16);
        assert_eq!(norm(json!({"vmMemoryGb": 4})), 4);
        assert_eq!(norm(json!({"vmMemoryGb": 128})), 128);
        for bad in [json!(3), json!(129), json!(-8), json!(12.5), json!("lots")] {
            assert_eq!(norm(json!({ "vmMemoryGb": bad })), 0, "{bad}");
        }
    }

    #[test]
    fn patch_merges_and_clears_custom_palette_overrides() {
        let current = sh_set_normalize_native_settings_json(
            json!({
                "power": {"onSleep": "pause"},
                "notifications": {"kinds": {"merged": false}},
                "appearance": {
                    "mode": "dark",
                    "palette": "custom",
                    "custom": {
                        "base": "nord",
                        "dark": {"accent": "#AABBCC", "bg": "evil"},
                        "light": {"bg": "#ffffff"}
                    }
                }
            })
            .to_string(),
            None,
        );
        let next = sh_set_apply_native_settings_patch_json(
            current,
            json!({
                "notifications": {"kinds": {"question": false}},
                "appearance": {"custom": {"dark": {}}}
            })
            .to_string(),
        );
        let v: Value = serde_json::from_str(&next).unwrap();
        assert_eq!(v["power"]["onSleep"], "pause");
        assert_eq!(v["notifications"]["kinds"]["merged"], false);
        assert_eq!(v["notifications"]["kinds"]["question"], false);
        assert_eq!(v["appearance"]["custom"]["dark"], json!({}));
        assert_eq!(v["appearance"]["custom"]["light"], json!({"bg": "#ffffff"}));
    }

    #[test]
    fn validators_and_legacy_ca_migration() {
        assert!(sh_set_is_valid_clock_time("00:00".into()));
        assert!(sh_set_is_valid_clock_time("23:59".into()));
        assert!(!sh_set_is_valid_clock_time("24:00".into()));
        assert!(!sh_set_is_valid_clock_time("7:00".into()));

        for ok in [
            "Terminal",
            "iTerm",
            "Visual Studio Code",
            "Cursor",
            "Zed Preview",
        ] {
            assert!(sh_set_is_valid_app_name(ok.into()), "{ok}");
        }
        for bad in ["", " Terminal", "a/b", "Terminal\"; x"] {
            assert!(!sh_set_is_valid_app_name(bad.into()), "{bad}");
        }
        for ok in ["nvim", "hx", "nvim -c Explore", "emacs -nw"] {
            assert!(sh_set_is_valid_terminal_command(ok.into()), "{ok}");
        }
        for bad in [
            "",
            "nvim;ls",
            "nvim && ls",
            "$(id)",
            "`id`",
            "nvim | x",
            "nvim  x",
        ] {
            assert!(!sh_set_is_valid_terminal_command(bad.into()), "{bad}");
        }

        assert_eq!(
            sh_set_normalize_folder("/Users/liam/Backups/".into(), "".into()),
            "/Users/liam/Backups"
        );
        assert_eq!(sh_set_normalize_folder("".into(), "/x".into()), "");
        assert_eq!(
            sh_set_normalize_folder("~/Backups".into(), "/x".into()),
            "/x"
        );

        let migrated: Value = serde_json::from_str(&sh_set_normalize_native_settings_json(
            json!({"stack": {"extraCaFile": "/Users/me/zscaler-root.pem"}}).to_string(),
            None,
        ))
        .unwrap();
        assert_eq!(
            migrated["stack"]["extraCaFiles"],
            json!(["/Users/me/zscaler-root.pem"])
        );
    }
}
