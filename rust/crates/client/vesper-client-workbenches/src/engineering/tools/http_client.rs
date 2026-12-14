//! Native HTTP Client API path helpers, auth/header inheritance, body preview/JSON formatting,
//! tree row building/filtering, and variable interpolation (`HttpClientAPI.swift`, `HttpClientLogic.swift`).

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::util::percent_encode_segment;

pub const DEFAULT_TIMEOUT_MS: i64 = 30_000;
pub const MIN_TIMEOUT_MS: i64 = 100;
pub const MAX_TIMEOUT_MS: i64 = 120_000;

fn is_var_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-')
}

/// Finds the next `{{ name }}` match at or after `from`, returning `(full_start, full_end, name)`.
fn find_next_var(raw: &str, from: usize) -> Option<(usize, usize, &str)> {
    let bytes = raw.as_bytes();
    let mut pos = from;
    while pos + 4 <= bytes.len() {
        let rel = raw.get(pos..)?.find("{{")?;
        let start = pos + rel;
        let mut idx = start + 2;
        while bytes.get(idx).is_some_and(u8::is_ascii_whitespace) {
            idx += 1;
        }
        let name_start = idx;
        while bytes.get(idx).is_some_and(|&b| is_var_char(b)) {
            idx += 1;
        }
        let name_end = idx;
        if name_end > name_start {
            while bytes.get(idx).is_some_and(u8::is_ascii_whitespace) {
                idx += 1;
            }
            if bytes.get(idx..idx + 2) == Some(b"}}") {
                let name = raw.get(name_start..name_end)?;
                return Some((start, idx + 2, name));
            }
        }
        pos = start + 2;
    }
    None
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct EnTlHttpKeyValue {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub value: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

pub type KeyValue = EnTlHttpKeyValue;

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct EnTlHttpEnvVar {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub secret_handle: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

pub type EnvVar = EnTlHttpEnvVar;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct EnTlHttpFolderSummary {
    pub id: String,
    #[serde(default)]
    pub parent_folder_id: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub default_auth_type: String,
    #[serde(default)]
    pub default_headers: Vec<EnTlHttpKeyValue>,
    #[serde(default)]
    pub sort_order: i64,
}

pub type FolderSummary = EnTlHttpFolderSummary;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct EnTlHttpRequestSummary {
    pub id: String,
    #[serde(default)]
    pub folder_id: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub sort_order: i64,
}

pub type RequestSummary = EnTlHttpRequestSummary;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnTlHttpInheritedAuthResult {
    pub label: String,
    pub source_name: String,
    pub from_workspace: bool,
    pub folder_id: Option<String>,
}

pub type InheritedAuthResult = EnTlHttpInheritedAuthResult;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnTlHttpBodyPreview {
    pub formatted: String,
    pub detected_kind: String,
    pub shiki_language: Option<String>,
    pub is_pretty_formatted: bool,
}

pub type BodyPreview = EnTlHttpBodyPreview;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnTlHttpTreeRow {
    pub id: String,
    pub depth: i64,
    pub kind: String,
    pub item_id: String,
    pub is_collapsed: bool,
    pub child_count: i64,
}

pub type TreeRow = EnTlHttpTreeRow;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VariableResolution {
    pub resolved: String,
    pub unresolved_variables: Vec<String>,
    pub secret_references: Vec<String>,
    pub substituted_variables: BTreeMap<String, String>,
}

pub fn api_path(route: &str, id: Option<&str>) -> Result<String, String> {
    let esc = || percent_encode_segment(id.unwrap_or_default());
    let path = match route {
        "workspaces" => "/api/v1/http/workspaces".to_string(),
        "workspace" => format!("/api/v1/http/workspaces/{}", esc()),
        "active_environment" => format!("/api/v1/http/workspaces/{}/active-environment", esc()),
        "workspace_environments" => format!("/api/v1/http/workspaces/{}/environments", esc()),
        "environment" => format!("/api/v1/http/environments/{}", esc()),
        "workspace_folders" => format!("/api/v1/http/workspaces/{}/folders", esc()),
        "folder" => format!("/api/v1/http/folders/{}", esc()),
        "workspace_requests" => format!("/api/v1/http/workspaces/{}/requests", esc()),
        "request" => format!("/api/v1/http/requests/{}", esc()),
        "request_executions" => format!("/api/v1/http/requests/{}/executions", esc()),
        "run_request" => format!("/api/v1/http/requests/{}/run", esc()),
        "import" => format!("/api/v1/http/workspaces/{}/import", esc()),
        other => return Err(format!("unknown http route: {other}")),
    };
    Ok(path)
}

pub fn method_info(method: &str) -> (String, &'static str, &'static str) {
    let upper = method.to_ascii_uppercase();
    let short = match upper.as_str() {
        "DELETE" => "DEL".to_string(),
        "OPTIONS" => "OPT".to_string(),
        _ => upper.clone(),
    };
    let (tone, token) = match upper.as_str() {
        "GET" => ("done", "state-done"),
        "POST" => ("accent", "accent"),
        "PUT" | "PATCH" => ("human", "state-human"),
        "DELETE" => ("blocked", "state-blocked"),
        _ => ("neutral", "text-secondary"),
    };
    (short, tone, token)
}

pub fn clamp_timeout_ms(ms: i64) -> i64 {
    if ms <= 0 {
        DEFAULT_TIMEOUT_MS
    } else {
        ms.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS)
    }
}

pub fn run_timeout_seconds(timeout_ms: i64) -> f64 {
    (clamp_timeout_ms(timeout_ms) as f64 / 1000.0 + 15.0).max(30.0)
}

pub fn auth_label(auth_type: &str) -> &'static str {
    match auth_type.trim().to_ascii_lowercase().as_str() {
        "inherit" => "Inherit from parent",
        "none" => "No auth",
        "bearer" => "Bearer Token",
        "basic" => "Basic Auth",
        "apikey" => "API Key",
        "oauth2" => "OAuth 2.0 (Client Credentials)",
        _ => "No auth",
    }
}

pub fn resolve_inherited_auth(
    workspace_name: &str,
    workspace_auth_type: &str,
    folders: &[FolderSummary],
    folder_id: Option<&str>,
) -> InheritedAuthResult {
    let mut by_id: HashMap<&str, &FolderSummary> = HashMap::new();
    for f in folders {
        by_id.insert(f.id.as_str(), f);
    }

    let mut chain: Vec<&FolderSummary> = Vec::new();
    let mut cur = folder_id;
    let mut seen: HashSet<&str> = HashSet::new();
    while let Some(id) = cur {
        if !seen.insert(id) {
            break;
        }
        let Some(&folder) = by_id.get(id) else {
            break;
        };
        chain.push(folder);
        cur = folder.parent_folder_id.as_deref();
    }

    for folder in chain {
        if !folder.default_auth_type.eq_ignore_ascii_case("inherit") {
            let summary = auth_label(&folder.default_auth_type);
            return InheritedAuthResult {
                label: format!("Folder \"{}\" ({summary})", folder.name),
                source_name: folder.name.clone(),
                from_workspace: false,
                folder_id: Some(folder.id.clone()),
            };
        }
    }

    let ws_summary = auth_label(workspace_auth_type);
    InheritedAuthResult {
        label: format!("Workspace \"{workspace_name}\" ({ws_summary})"),
        source_name: workspace_name.to_string(),
        from_workspace: true,
        folder_id: None,
    }
}

pub fn inherited_enabled_header_count(
    workspace_headers: &[KeyValue],
    folders: &[FolderSummary],
    folder_id: Option<&str>,
) -> i64 {
    let mut by_id: HashMap<&str, &FolderSummary> = HashMap::new();
    for f in folders {
        by_id.insert(f.id.as_str(), f);
    }

    let mut chain: Vec<&FolderSummary> = Vec::new();
    let mut cur = folder_id;
    let mut seen: HashSet<&str> = HashSet::new();
    while let Some(id) = cur {
        if !seen.insert(id) {
            break;
        }
        let Some(&folder) = by_id.get(id) else {
            break;
        };
        chain.push(folder);
        cur = folder.parent_folder_id.as_deref();
    }
    chain.reverse();

    let mut merged: HashMap<String, bool> = HashMap::new();
    let apply = |list: &[KeyValue], merged: &mut HashMap<String, bool>| {
        for kv in list {
            let k = kv.key.trim();
            if k.is_empty() {
                continue;
            }
            merged.insert(k.to_ascii_lowercase(), kv.enabled);
        }
    };

    apply(workspace_headers, &mut merged);
    for folder in chain {
        apply(&folder.default_headers, &mut merged);
    }
    merged.values().filter(|&&enabled| enabled).count() as i64
}

pub fn format_json(raw: &str) -> Option<String> {
    let val: Value = serde_json::from_str(raw).ok()?;
    match &val {
        Value::Object(_) | Value::Array(_) => serde_json::to_string_pretty(&val).ok(),
        _ => None,
    }
}

pub fn content_type(headers: &HashMap<String, Vec<String>>) -> Option<String> {
    for (k, values) in headers {
        if k.eq_ignore_ascii_case("Content-Type")
            && let Some(first) = values.first().map(|s| s.trim()).filter(|s| !s.is_empty())
        {
            return Some(first.to_string());
        }
    }
    None
}

pub fn format_body_preview(raw: &str, content_type: Option<&str>) -> BodyPreview {
    let mime = content_type
        .and_then(|ct| ct.split(';').next())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();

    if mime.contains("json") {
        if let Some(pretty) = format_json(raw) {
            return BodyPreview {
                formatted: pretty,
                detected_kind: "json".to_string(),
                shiki_language: Some("json".to_string()),
                is_pretty_formatted: true,
            };
        }
        return BodyPreview {
            formatted: raw.to_string(),
            detected_kind: "json".to_string(),
            shiki_language: Some("json".to_string()),
            is_pretty_formatted: false,
        };
    }
    if mime.contains("html") {
        return BodyPreview {
            formatted: raw.to_string(),
            detected_kind: "html".to_string(),
            shiki_language: Some("html".to_string()),
            is_pretty_formatted: false,
        };
    }
    if mime.contains("xml") || mime.contains("svg") {
        return BodyPreview {
            formatted: raw.to_string(),
            detected_kind: "xml".to_string(),
            shiki_language: Some("html".to_string()),
            is_pretty_formatted: false,
        };
    }
    if mime.contains("yaml") || mime.contains("yml") {
        return BodyPreview {
            formatted: raw.to_string(),
            detected_kind: "yaml".to_string(),
            shiki_language: Some("yaml".to_string()),
            is_pretty_formatted: false,
        };
    }
    if mime.contains("javascript") || mime.contains("ecmascript") {
        return BodyPreview {
            formatted: raw.to_string(),
            detected_kind: "javascript".to_string(),
            shiki_language: Some("javascript".to_string()),
            is_pretty_formatted: false,
        };
    }
    if mime.contains("css") {
        return BodyPreview {
            formatted: raw.to_string(),
            detected_kind: "css".to_string(),
            shiki_language: Some("css".to_string()),
            is_pretty_formatted: false,
        };
    }
    if mime.contains("markdown") {
        return BodyPreview {
            formatted: raw.to_string(),
            detected_kind: "markdown".to_string(),
            shiki_language: Some("markdown".to_string()),
            is_pretty_formatted: false,
        };
    }

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return BodyPreview {
            formatted: raw.to_string(),
            detected_kind: "text".to_string(),
            shiki_language: None,
            is_pretty_formatted: false,
        };
    }
    if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && let Some(pretty) = format_json(raw)
    {
        return BodyPreview {
            formatted: pretty,
            detected_kind: "json".to_string(),
            shiki_language: Some("json".to_string()),
            is_pretty_formatted: true,
        };
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("<!doctype html") || lower.starts_with("<html") {
        return BodyPreview {
            formatted: raw.to_string(),
            detected_kind: "html".to_string(),
            shiki_language: Some("html".to_string()),
            is_pretty_formatted: false,
        };
    }
    if lower.starts_with("<?xml")
        || (trimmed.starts_with('<') && (trimmed.contains("</") || trimmed.contains("/>")))
    {
        return BodyPreview {
            formatted: raw.to_string(),
            detected_kind: "xml".to_string(),
            shiki_language: Some("html".to_string()),
            is_pretty_formatted: false,
        };
    }
    BodyPreview {
        formatted: raw.to_string(),
        detected_kind: "text".to_string(),
        shiki_language: None,
        is_pretty_formatted: false,
    }
}

pub fn format_bytes(bytes: i64) -> String {
    let clamped = bytes.max(0);
    if clamped < 1024 {
        return format!("{clamped} B");
    }
    if clamped < 1024 * 1024 {
        return format!("{:.1} KB", clamped as f64 / 1024.0);
    }
    format!("{:.2} MB", clamped as f64 / (1024.0 * 1024.0))
}

pub fn status_tone(status_code: i64, error: Option<&str>) -> &'static str {
    if error.is_some_and(|e| !e.is_empty()) {
        return "blocked";
    }
    if status_code <= 0 {
        return "neutral";
    }
    if status_code < 300 {
        return "done";
    }
    if status_code < 400 {
        return "human";
    }
    "blocked"
}

pub fn status_badge_text(status_code: i64, status_text: &str, error: Option<&str>) -> String {
    if error.is_some_and(|e| !e.is_empty()) {
        return "ERROR".to_string();
    }
    let trimmed = status_text.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    if status_code > 0 {
        status_code.to_string()
    } else {
        "—".to_string()
    }
}

pub fn env_color_token(color: &str) -> &'static str {
    match color.trim().to_ascii_lowercase().as_str() {
        "green" => "state-done",
        "amber" => "state-human",
        "red" => "state-blocked",
        "blue" | "purple" => "accent",
        _ => "text-tertiary",
    }
}

pub fn default_env_color(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if lower.contains("prod") && !lower.contains("non") {
        "red"
    } else if lower.contains("stag") {
        "amber"
    } else {
        "green"
    }
}

pub fn matches_filter(name: &str, url: &str, method: &str, query: &str) -> bool {
    let trimmed = query.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return true;
    }
    name.to_ascii_lowercase().contains(&trimmed)
        || url.to_ascii_lowercase().contains(&trimmed)
        || method.to_ascii_lowercase().contains(&trimmed)
}

pub fn visible_tree_rows(
    folders: &[FolderSummary],
    requests: &[RequestSummary],
    filter: &str,
    collapsed_folders: &[String],
) -> Vec<TreeRow> {
    let trimmed_filter = filter.trim();
    let is_filtering = !trimmed_filter.is_empty();
    let lower_filter = trimmed_filter.to_ascii_lowercase();
    let collapsed: HashSet<&str> = collapsed_folders.iter().map(String::as_str).collect();
    let folder_ids: HashSet<&str> = folders.iter().map(|f| f.id.as_str()).collect();

    let mut sorted_folders: Vec<&FolderSummary> = folders.iter().collect();
    sorted_folders.sort_by(|a, b| {
        a.sort_order
            .cmp(&b.sort_order)
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut sorted_requests: Vec<&RequestSummary> = requests.iter().collect();
    sorted_requests.sort_by(|a, b| {
        a.sort_order
            .cmp(&b.sort_order)
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut folders_by_parent: HashMap<Option<&str>, Vec<&FolderSummary>> = HashMap::new();
    for f in sorted_folders {
        let key = f
            .parent_folder_id
            .as_deref()
            .filter(|pid| folder_ids.contains(pid));
        folders_by_parent.entry(key).or_default().push(f);
    }

    let mut requests_by_folder: HashMap<Option<&str>, Vec<&RequestSummary>> = HashMap::new();
    for r in sorted_requests {
        let key = r
            .folder_id
            .as_deref()
            .filter(|fid| folder_ids.contains(fid));
        requests_by_folder.entry(key).or_default().push(r);
    }

    let mut visited: HashSet<&str> = HashSet::new();
    build_tree_rows(
        None,
        0,
        is_filtering,
        trimmed_filter,
        &lower_filter,
        &collapsed,
        &folders_by_parent,
        &requests_by_folder,
        &mut visited,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_tree_rows<'a>(
    parent_id: Option<&'a str>,
    depth: i64,
    is_filtering: bool,
    trimmed_filter: &str,
    lower_filter: &str,
    collapsed: &HashSet<&str>,
    folders_by_parent: &HashMap<Option<&'a str>, Vec<&'a FolderSummary>>,
    requests_by_folder: &HashMap<Option<&'a str>, Vec<&'a RequestSummary>>,
    visited: &mut HashSet<&'a str>,
) -> Vec<TreeRow> {
    let mut rows = Vec::new();
    if let Some(children) = folders_by_parent.get(&parent_id) {
        for folder in children {
            if !visited.insert(folder.id.as_str()) {
                continue;
            }
            let direct_req = requests_by_folder
                .get(&Some(folder.id.as_str()))
                .map(Vec::len)
                .unwrap_or(0);
            let direct_folder = folders_by_parent
                .get(&Some(folder.id.as_str()))
                .map(Vec::len)
                .unwrap_or(0);
            let child_count = (direct_req + direct_folder) as i64;
            let descendant_rows = build_tree_rows(
                Some(folder.id.as_str()),
                depth + 1,
                is_filtering,
                trimmed_filter,
                lower_filter,
                collapsed,
                folders_by_parent,
                requests_by_folder,
                visited,
            );

            if is_filtering {
                let folder_matches = folder.name.to_ascii_lowercase().contains(lower_filter);
                if !folder_matches && descendant_rows.is_empty() {
                    continue;
                }
                rows.push(TreeRow {
                    id: format!("folder:{}", folder.id),
                    depth,
                    kind: "folder".to_string(),
                    item_id: folder.id.clone(),
                    is_collapsed: false,
                    child_count,
                });
                rows.extend(descendant_rows);
            } else {
                let is_collapsed = collapsed.contains(folder.id.as_str());
                rows.push(TreeRow {
                    id: format!("folder:{}", folder.id),
                    depth,
                    kind: "folder".to_string(),
                    item_id: folder.id.clone(),
                    is_collapsed,
                    child_count,
                });
                if !is_collapsed {
                    rows.extend(descendant_rows);
                }
            }
        }
    }

    if let Some(reqs) = requests_by_folder.get(&parent_id) {
        for req in reqs {
            if is_filtering && !matches_filter(&req.name, &req.url, &req.method, trimmed_filter) {
                continue;
            }
            rows.push(TreeRow {
                id: format!("req:{}", req.id),
                depth,
                kind: "request".to_string(),
                item_id: req.id.clone(),
                is_collapsed: false,
                child_count: 0,
            });
        }
    }
    rows
}

pub fn effective_workspace_id(
    workspace_ids: &[String],
    selected_id: Option<&str>,
    remembered_id: Option<&str>,
) -> Option<String> {
    if let Some(sel) = selected_id
        && workspace_ids.iter().any(|id| id == sel)
    {
        return Some(sel.to_string());
    }
    if let Some(rem) = remembered_id
        && workspace_ids.iter().any(|id| id == rem)
    {
        return Some(rem.to_string());
    }
    workspace_ids.first().cloned()
}

pub fn effective_request_id(request_ids: &[String], selected_id: Option<&str>) -> Option<String> {
    if let Some(sel) = selected_id
        && request_ids.iter().any(|id| id == sel)
    {
        return Some(sel.to_string());
    }
    request_ids.first().cloned()
}

pub fn active_variables(
    default_vars: &[EnvVar],
    env_vars: Option<&[EnvVar]>,
) -> (BTreeMap<String, String>, BTreeMap<String, String>) {
    let mut plain: BTreeMap<String, String> = BTreeMap::new();
    let mut secrets: BTreeMap<String, String> = BTreeMap::new();

    let apply = |list: &[EnvVar],
                 plain: &mut BTreeMap<String, String>,
                 secrets: &mut BTreeMap<String, String>| {
        for item in list {
            if !item.enabled {
                continue;
            }
            let key = item.key.trim();
            if key.is_empty() {
                continue;
            }
            let handle = item.secret_handle.trim();
            if !handle.is_empty() {
                secrets.insert(key.to_string(), handle.to_string());
                plain.remove(key);
            } else {
                plain.insert(key.to_string(), item.value.clone());
                secrets.remove(key);
            }
        }
    };

    apply(default_vars, &mut plain, &mut secrets);
    if let Some(ev) = env_vars {
        apply(ev, &mut plain, &mut secrets);
    }
    (plain, secrets)
}

pub fn interpolate_preview(
    raw: &str,
    default_vars: &[EnvVar],
    env_vars: Option<&[EnvVar]>,
) -> VariableResolution {
    if !raw.contains("{{") {
        return VariableResolution {
            resolved: raw.to_string(),
            unresolved_variables: Vec::new(),
            secret_references: Vec::new(),
            substituted_variables: BTreeMap::new(),
        };
    }

    let (plain, secrets) = active_variables(default_vars, env_vars);
    let mut output = String::with_capacity(raw.len());
    let mut cursor = 0usize;
    let mut unresolved: Vec<String> = Vec::new();
    let mut unresolved_seen: HashSet<String> = HashSet::new();
    let mut secret_refs: Vec<String> = Vec::new();
    let mut secret_seen: HashSet<String> = HashSet::new();
    let mut substituted: BTreeMap<String, String> = BTreeMap::new();

    while let Some((full_start, full_end, name)) = find_next_var(raw, cursor) {
        if full_start > cursor
            && let Some(prefix) = raw.get(cursor..full_start)
        {
            output.push_str(prefix);
        }
        let full_match = raw.get(full_start..full_end).unwrap_or("");
        if let Some(handle) = name.strip_prefix("secret:") {
            output.push_str(&format!("•••(secret:{handle})"));
            if !handle.is_empty() && secret_seen.insert(handle.to_string()) {
                secret_refs.push(handle.to_string());
            }
        } else if let Some(handle) = secrets.get(name) {
            output.push_str(&format!("•••(secret:{handle})"));
            if secret_seen.insert(handle.clone()) {
                secret_refs.push(handle.clone());
            }
        } else if let Some(val) = plain.get(name) {
            output.push_str(val);
            substituted.insert(name.to_string(), val.clone());
        } else {
            output.push_str(full_match);
            if unresolved_seen.insert(name.to_string()) {
                unresolved.push(name.to_string());
            }
        }
        cursor = full_end;
    }

    if cursor < raw.len()
        && let Some(tail) = raw.get(cursor..)
    {
        output.push_str(tail);
    }

    VariableResolution {
        resolved: output,
        unresolved_variables: unresolved,
        secret_references: secret_refs,
        substituted_variables: substituted,
    }
}

// --- Typed UniFFI exports ---

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnTlHttpMethodInfo {
    pub short_label: String,
    pub tone: String,
    pub color_token: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnTlHttpActiveVars {
    pub plain: HashMap<String, String>,
    pub secrets: HashMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnTlHttpVariableResolution {
    pub resolved: String,
    pub unresolved_variables: Vec<String>,
    pub secret_references: Vec<String>,
    pub substituted_variables: HashMap<String, String>,
}

#[uniffi::export]
pub fn en_tl_http_method_info(method: String) -> EnTlHttpMethodInfo {
    let (short_label, tone, color_token) = method_info(&method);
    EnTlHttpMethodInfo {
        short_label,
        tone: tone.to_string(),
        color_token: color_token.to_string(),
    }
}

#[uniffi::export]
pub fn en_tl_http_clamp_timeout_ms(ms: i64) -> i64 {
    clamp_timeout_ms(ms)
}

#[uniffi::export]
pub fn en_tl_http_run_timeout_seconds(timeout_ms: i64) -> f64 {
    run_timeout_seconds(timeout_ms)
}

#[uniffi::export]
pub fn en_tl_http_auth_label(auth_type: String) -> String {
    auth_label(&auth_type).to_string()
}

#[uniffi::export]
pub fn en_tl_http_resolve_inherited_auth(
    workspace_name: String,
    workspace_auth_type: String,
    folders: Vec<EnTlHttpFolderSummary>,
    folder_id: Option<String>,
) -> EnTlHttpInheritedAuthResult {
    resolve_inherited_auth(
        &workspace_name,
        &workspace_auth_type,
        &folders,
        folder_id.as_deref(),
    )
}

#[uniffi::export]
pub fn en_tl_http_inherited_enabled_header_count(
    workspace_headers: Vec<EnTlHttpKeyValue>,
    folders: Vec<EnTlHttpFolderSummary>,
    folder_id: Option<String>,
) -> i64 {
    inherited_enabled_header_count(&workspace_headers, &folders, folder_id.as_deref())
}

#[uniffi::export]
pub fn en_tl_http_format_json(raw: String) -> Option<String> {
    format_json(&raw)
}

#[uniffi::export]
pub fn en_tl_http_content_type(headers: HashMap<String, Vec<String>>) -> Option<String> {
    content_type(&headers)
}

#[uniffi::export(default(content_type = None))]
pub fn en_tl_http_format_body_preview(
    raw: String,
    content_type: Option<String>,
) -> EnTlHttpBodyPreview {
    format_body_preview(&raw, content_type.as_deref())
}

#[uniffi::export]
pub fn en_tl_http_format_bytes(bytes: i64) -> String {
    format_bytes(bytes)
}

#[uniffi::export]
pub fn en_tl_http_status_tone(status_code: i64, error: Option<String>) -> String {
    status_tone(status_code, error.as_deref()).to_string()
}

#[uniffi::export]
pub fn en_tl_http_status_badge_text(
    status_code: i64,
    status_text: String,
    error: Option<String>,
) -> String {
    status_badge_text(status_code, &status_text, error.as_deref())
}

#[uniffi::export]
pub fn en_tl_http_env_color_token(color: String) -> String {
    env_color_token(&color).to_string()
}

#[uniffi::export]
pub fn en_tl_http_default_env_color(name: String) -> String {
    default_env_color(&name).to_string()
}

#[uniffi::export]
pub fn en_tl_http_matches_filter(name: String, url: String, method: String, query: String) -> bool {
    matches_filter(&name, &url, &method, &query)
}

#[uniffi::export]
pub fn en_tl_http_visible_tree_rows(
    folders: Vec<EnTlHttpFolderSummary>,
    requests: Vec<EnTlHttpRequestSummary>,
    filter: String,
    collapsed_folders: Vec<String>,
) -> Vec<EnTlHttpTreeRow> {
    visible_tree_rows(&folders, &requests, &filter, &collapsed_folders)
}

#[uniffi::export]
pub fn en_tl_http_effective_workspace_id(
    workspace_ids: Vec<String>,
    selected_id: Option<String>,
    remembered_id: Option<String>,
) -> Option<String> {
    effective_workspace_id(
        &workspace_ids,
        selected_id.as_deref(),
        remembered_id.as_deref(),
    )
}

#[uniffi::export]
pub fn en_tl_http_effective_request_id(
    request_ids: Vec<String>,
    selected_id: Option<String>,
) -> Option<String> {
    effective_request_id(&request_ids, selected_id.as_deref())
}

#[uniffi::export]
pub fn en_tl_http_active_variables(
    default_vars: Vec<EnTlHttpEnvVar>,
    env_vars: Option<Vec<EnTlHttpEnvVar>>,
) -> EnTlHttpActiveVars {
    let (plain, secrets) = active_variables(&default_vars, env_vars.as_deref());
    EnTlHttpActiveVars {
        plain: plain.into_iter().collect(),
        secrets: secrets.into_iter().collect(),
    }
}

#[uniffi::export]
pub fn en_tl_http_interpolate_preview(
    raw: String,
    default_vars: Vec<EnTlHttpEnvVar>,
    env_vars: Option<Vec<EnTlHttpEnvVar>>,
) -> EnTlHttpVariableResolution {
    let res = interpolate_preview(&raw, &default_vars, env_vars.as_deref());
    EnTlHttpVariableResolution {
        resolved: res.resolved,
        unresolved_variables: res.unresolved_variables,
        secret_references: res.secret_references,
        substituted_variables: res.substituted_variables.into_iter().collect(),
    }
}

#[uniffi::export]
pub fn en_api_http_path(route: String, id: Option<String>) -> Option<String> {
    api_path(&route, id.as_deref()).ok()
}

// MARK: - Wire DTOs & Dispatch

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiPathReq {
    route: String,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Serialize)]
struct PathResp {
    path: String,
}

#[derive(Deserialize)]
struct StringReq {
    value: String,
}

#[derive(Serialize)]
struct StringResp {
    value: String,
}

#[derive(Serialize)]
struct OptStringResp {
    value: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MethodInfoResp {
    short_label: String,
    tone: String,
    color_token: String,
}

#[derive(Deserialize)]
struct IntReq {
    value: i64,
}

#[derive(Serialize)]
struct IntResp {
    value: i64,
}

#[derive(Serialize)]
struct FloatResp {
    value: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InheritedAuthReq {
    workspace_name: String,
    workspace_auth_type: String,
    folders: Vec<FolderSummary>,
    #[serde(default)]
    folder_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InheritedHeadersReq {
    workspace_headers: Vec<KeyValue>,
    folders: Vec<FolderSummary>,
    #[serde(default)]
    folder_id: Option<String>,
}

#[derive(Deserialize)]
struct ContentTypeReq {
    headers: HashMap<String, Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BodyPreviewReq {
    raw: String,
    #[serde(default)]
    content_type: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatusToneReq {
    status_code: i64,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatusBadgeReq {
    status_code: i64,
    #[serde(default)]
    status_text: String,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
struct MatchesFilterReq {
    name: String,
    url: String,
    method: String,
    query: String,
}

#[derive(Serialize)]
struct BoolResp {
    value: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TreeRowsReq {
    folders: Vec<FolderSummary>,
    requests: Vec<RequestSummary>,
    #[serde(default)]
    filter: String,
    #[serde(default)]
    collapsed_folders: Vec<String>,
}

#[derive(Serialize)]
struct TreeRowsResp {
    rows: Vec<TreeRow>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EffectiveWsReq {
    workspace_ids: Vec<String>,
    #[serde(default)]
    selected_id: Option<String>,
    #[serde(default)]
    remembered_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EffectiveReqReq {
    request_ids: Vec<String>,
    #[serde(default)]
    selected_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActiveVarsReq {
    default_vars: Vec<EnvVar>,
    #[serde(default)]
    env_vars: Option<Vec<EnvVar>>,
}

#[derive(Serialize)]
struct ActiveVarsResp {
    plain: BTreeMap<String, String>,
    secrets: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InterpolateReq {
    raw: String,
    default_vars: Vec<EnvVar>,
    #[serde(default)]
    env_vars: Option<Vec<EnvVar>>,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "http.api_path" => {
            let req: ApiPathReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let path = api_path(&req.route, req.id.as_deref())?;
            serde_json::to_string(&PathResp { path }).map_err(|e| e.to_string())
        }
        "http.method_info" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let (short_label, tone, color_token) = method_info(&req.value);
            serde_json::to_string(&MethodInfoResp {
                short_label,
                tone: tone.to_string(),
                color_token: color_token.to_string(),
            })
            .map_err(|e| e.to_string())
        }
        "http.clamp_timeout_ms" => {
            let req: IntReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&IntResp {
                value: clamp_timeout_ms(req.value),
            })
            .map_err(|e| e.to_string())
        }
        "http.run_timeout_seconds" => {
            let req: IntReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&FloatResp {
                value: run_timeout_seconds(req.value),
            })
            .map_err(|e| e.to_string())
        }
        "http.auth_label" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: auth_label(&req.value).to_string(),
            })
            .map_err(|e| e.to_string())
        }
        "http.resolve_inherited_auth" => {
            let req: InheritedAuthReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let res = resolve_inherited_auth(
                &req.workspace_name,
                &req.workspace_auth_type,
                &req.folders,
                req.folder_id.as_deref(),
            );
            serde_json::to_string(&res).map_err(|e| e.to_string())
        }
        "http.inherited_enabled_header_count" => {
            let req: InheritedHeadersReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let value = inherited_enabled_header_count(
                &req.workspace_headers,
                &req.folders,
                req.folder_id.as_deref(),
            );
            serde_json::to_string(&IntResp { value }).map_err(|e| e.to_string())
        }
        "http.format_json" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: format_json(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "http.content_type" => {
            let req: ContentTypeReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: content_type(&req.headers),
            })
            .map_err(|e| e.to_string())
        }
        "http.format_body_preview" => {
            let req: BodyPreviewReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let preview = format_body_preview(&req.raw, req.content_type.as_deref());
            serde_json::to_string(&preview).map_err(|e| e.to_string())
        }
        "http.format_bytes" => {
            let req: IntReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: format_bytes(req.value),
            })
            .map_err(|e| e.to_string())
        }
        "http.status_tone" => {
            let req: StatusToneReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: status_tone(req.status_code, req.error.as_deref()).to_string(),
            })
            .map_err(|e| e.to_string())
        }
        "http.status_badge_text" => {
            let req: StatusBadgeReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: status_badge_text(req.status_code, &req.status_text, req.error.as_deref()),
            })
            .map_err(|e| e.to_string())
        }
        "http.env_color_token" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: env_color_token(&req.value).to_string(),
            })
            .map_err(|e| e.to_string())
        }
        "http.default_env_color" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: default_env_color(&req.value).to_string(),
            })
            .map_err(|e| e.to_string())
        }
        "http.matches_filter" => {
            let req: MatchesFilterReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: matches_filter(&req.name, &req.url, &req.method, &req.query),
            })
            .map_err(|e| e.to_string())
        }
        "http.visible_tree_rows" => {
            let req: TreeRowsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let rows = visible_tree_rows(
                &req.folders,
                &req.requests,
                &req.filter,
                &req.collapsed_folders,
            );
            serde_json::to_string(&TreeRowsResp { rows }).map_err(|e| e.to_string())
        }
        "http.effective_workspace_id" => {
            let req: EffectiveWsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: effective_workspace_id(
                    &req.workspace_ids,
                    req.selected_id.as_deref(),
                    req.remembered_id.as_deref(),
                ),
            })
            .map_err(|e| e.to_string())
        }
        "http.effective_request_id" => {
            let req: EffectiveReqReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: effective_request_id(&req.request_ids, req.selected_id.as_deref()),
            })
            .map_err(|e| e.to_string())
        }
        "http.active_variables" => {
            let req: ActiveVarsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let (plain, secrets) = active_variables(&req.default_vars, req.env_vars.as_deref());
            serde_json::to_string(&ActiveVarsResp { plain, secrets }).map_err(|e| e.to_string())
        }
        "http.interpolate_preview" => {
            let req: InterpolateReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let res = interpolate_preview(&req.raw, &req.default_vars, req.env_vars.as_deref());
            serde_json::to_string(&res).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown http op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn method_timeout_and_status_helpers() {
        assert_eq!(
            method_info("delete"),
            ("DEL".to_string(), "blocked", "state-blocked")
        );
        assert_eq!(
            method_info("options"),
            ("OPT".to_string(), "neutral", "text-secondary")
        );
        assert_eq!(clamp_timeout_ms(0), 30_000);
        assert_eq!(clamp_timeout_ms(10), 100);
        assert_eq!(clamp_timeout_ms(999_999), 120_000);
        assert!((run_timeout_seconds(30_000) - 45.0).abs() < 1e-9);
        assert!((run_timeout_seconds(5_000) - 30.0).abs() < 1e-9);
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(status_tone(200, Some("err")), "blocked");
        assert_eq!(status_badge_text(204, "", None), "204");
        assert_eq!(default_env_color("prod"), "red");
        assert_eq!(default_env_color("nonprod"), "green");
        assert_eq!(default_env_color("staging"), "amber");
        assert_eq!(
            api_path("request_executions", Some("a/b")).unwrap(),
            "/api/v1/http/requests/a%2Fb/executions"
        );
    }

    #[test]
    fn body_preview_and_json_safety() {
        assert!(format_json("42").is_none());
        assert!(format_json("\"hello\"").is_none());
        assert!(format_json("{bad").is_none());

        let preview =
            format_body_preview("{\"b\":2,\"a\":1}", Some("application/json; charset=utf-8"));
        assert_eq!(preview.detected_kind, "json");
        assert!(preview.is_pretty_formatted);
        assert!(preview.formatted.contains('\n'));

        let xml = format_body_preview("<note><b/></note>", Some("application/xml"));
        assert_eq!(xml.detected_kind, "xml");
        assert_eq!(xml.shiki_language.as_deref(), Some("html"));
    }

    #[test]
    fn interpolation_merges_workspace_env_and_secrets() {
        let ws_vars = vec![
            EnvVar {
                key: "base_url".into(),
                value: "https://default.example.com".into(),
                secret_handle: String::new(),
                enabled: true,
            },
            EnvVar {
                key: "api_version".into(),
                value: "v1".into(),
                secret_handle: String::new(),
                enabled: true,
            },
            EnvVar {
                key: "disabled_var".into(),
                value: "ignored".into(),
                secret_handle: String::new(),
                enabled: false,
            },
        ];
        let env_vars = vec![
            EnvVar {
                key: "base_url".into(),
                value: "https://nonprod.example.com".into(),
                secret_handle: String::new(),
                enabled: true,
            },
            EnvVar {
                key: "api_key".into(),
                value: String::new(),
                secret_handle: "np-key".into(),
                enabled: true,
            },
        ];
        let res = interpolate_preview(
            "{{base_url}}/{{api_version}}/items?key={{api_key}}&tok={{secret:svc-tok}}&x={{disabled_var}}&y={{missing}}",
            &ws_vars,
            Some(&env_vars),
        );
        assert_eq!(
            res.resolved,
            "https://nonprod.example.com/v1/items?key=•••(secret:np-key)&tok=•••(secret:svc-tok)&x={{disabled_var}}&y={{missing}}"
        );
        assert_eq!(res.secret_references, vec!["np-key", "svc-tok"]);
        assert_eq!(res.unresolved_variables, vec!["disabled_var", "missing"]);
    }
}
