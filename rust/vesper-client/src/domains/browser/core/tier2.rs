//! Browser Tier 2 logic: profile helpers, tab group ordering, split view transitions,
//! AutoFill origin/PSL credential matching, Apple Passwords CSV parsing, strong password generation,
//! and WebExtension manifest validation (`BrowserTier2Logic.swift`).

use std::collections::HashSet;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::Read;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::url_util::{is_covered, is_ip_address, normalize_host, normalize_host_psl, parse_url};

/// Extra private/local multi-tenant suffixes guaranteed to isolate sibling tenants
/// even if a `psl` crate snapshot doesn't include them yet.
const EXTRA_PUBLIC_SUFFIXES: &[&str] = &[
    "localhost",
    "local",
    "internal",
    "github.io",
    "vercel.app",
    "pages.dev",
    "netlify.app",
    "s3.amazonaws.com",
    "ts.net",
    "workers.dev",
    "fly.dev",
    "herokuapp.com",
    "onrender.com",
    "web.app",
    "firebaseapp.com",
    "azurewebsites.net",
    "ngrok-free.app",
    "duckdns.org",
    "blogspot.com",
    "myshopify.com",
    "supabase.co",
    "compute.amazonaws.com",
    "gc.ca",
];

/// Computes the registrable domain (eTLD+1) using `psl` plus `EXTRA_PUBLIC_SUFFIXES`
/// for multi-tenant isolation. Returns `None` for IPs, single-label hosts, invalid hosts,
/// or bare public suffixes.
pub fn registrable_domain(raw_host: &str) -> Option<String> {
    let host = normalize_host_psl(raw_host)?;
    if is_ip_address(&host) {
        return None;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return None;
    }
    if labels
        .last()
        .is_some_and(|l| l.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }

    // Check extra multi-tenant suffixes first (longest suffix wins).
    let mut extra_suffix_labels: usize = 0;
    for suffix in EXTRA_PUBLIC_SUFFIXES {
        if host == *suffix {
            let cnt = suffix.split('.').count();
            if cnt > extra_suffix_labels {
                extra_suffix_labels = cnt;
            }
        } else if let Some(prefix) = host.strip_suffix(suffix)
            && prefix.ends_with('.')
        {
            let cnt = suffix.split('.').count();
            if cnt > extra_suffix_labels {
                extra_suffix_labels = cnt;
            }
        }
    }

    let psl_domain = psl::domain(host.as_bytes())
        .and_then(|d| std::str::from_utf8(d.as_bytes()).ok())
        .map(str::to_string);

    let psl_suffix_labels = match &psl_domain {
        Some(dom) => {
            let dom_labels = dom.split('.').count();
            dom_labels.saturating_sub(1)
        }
        None => {
            // `psl::domain` returns None for bare public suffixes!
            return None;
        }
    };

    let effective_suffix_labels = psl_suffix_labels.max(extra_suffix_labels);
    if labels.len() <= effective_suffix_labels {
        return None;
    }
    let start = labels.len() - (effective_suffix_labels + 1);
    Some(labels[start..].join("."))
}

pub fn domain_group(raw_host: &str) -> String {
    let Some(host) = normalize_host_psl(raw_host) else {
        return raw_host.trim().to_lowercase();
    };
    registrable_domain(&host).unwrap_or(host)
}

pub fn profile_defaults(name: &str, icon: &str, existing_count: usize) -> (String, String) {
    let cleaned = name.trim();
    let final_name = if cleaned.is_empty() {
        format!("Profile {}", existing_count + 1)
    } else {
        cleaned.to_string()
    };
    let final_icon = if icon.is_empty() {
        "person.crop.circle".to_string()
    } else {
        icon.to_string()
    };
    (final_name, final_icon)
}

pub fn can_delete_profile(id: &str, profile_ids: &[String]) -> bool {
    profile_ids.len() > 1 && profile_ids.iter().any(|p| p.eq_ignore_ascii_case(id))
}

pub fn clamp_split_ratio(ratio: f64) -> f64 {
    if !ratio.is_finite() {
        return 0.5;
    }
    ratio.clamp(0.2, 0.8)
}

pub fn move_indices(ids: &[String], source_id: &str, target_id: &str) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..ids.len()).collect();
    if source_id == target_id {
        return indices;
    }
    let Some(from) = ids.iter().position(|id| id == source_id) else {
        return indices;
    };
    let Some(to) = ids.iter().position(|id| id == target_id) else {
        return indices;
    };
    let moved = indices.remove(from);
    let insert_idx = if from < to { to - 1 } else { to };
    indices.insert(insert_idx, moved);
    indices
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TabOrderItem {
    pub is_pinned: bool,
    pub group_id: Option<String>,
}

pub fn tab_group_display_order(tabs: &[TabOrderItem], group_ids: &[String]) -> Vec<usize> {
    let mut result = Vec::with_capacity(tabs.len());
    let mut regular = Vec::new();
    for (idx, tab) in tabs.iter().enumerate() {
        if tab.is_pinned {
            result.push(idx);
        } else {
            regular.push((idx, tab.group_id.as_deref()));
        }
    }
    let valid_groups: HashSet<String> = group_ids.iter().map(|g| g.to_lowercase()).collect();
    for gid in group_ids {
        for &(idx, tgid) in &regular {
            if tgid.is_some_and(|g| g.eq_ignore_ascii_case(gid)) {
                result.push(idx);
            }
        }
    }
    for &(idx, tgid) in &regular {
        let is_valid = tgid.is_some_and(|g| valid_groups.contains(&g.to_lowercase()));
        if !is_valid {
            result.push(idx);
        }
    }
    result
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitStateWire {
    pub primary_tab_id: Option<String>,
    pub secondary_tab_id: Option<String>,
    pub ratio: f64,
}

impl SplitStateWire {
    pub fn is_split(&self) -> bool {
        match (&self.primary_tab_id, &self.secondary_tab_id) {
            (Some(p), Some(s)) => !p.eq_ignore_ascii_case(s),
            _ => false,
        }
    }
}

pub fn reconcile_split_after_close(
    closed_tab_id: &str,
    state: &SplitStateWire,
    remaining_tab_ids: &[String],
) -> SplitStateWire {
    let remaining: HashSet<String> = remaining_tab_ids.iter().map(|s| s.to_lowercase()).collect();
    let contains = |id: &str| remaining.contains(&id.to_lowercase());
    let mut next = state.clone();

    if next
        .secondary_tab_id
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case(closed_tab_id))
    {
        next.secondary_tab_id = None;
    } else if next
        .primary_tab_id
        .as_deref()
        .is_some_and(|p| p.eq_ignore_ascii_case(closed_tab_id))
    {
        if let Some(sec) = next.secondary_tab_id.clone() {
            if contains(&sec) {
                next.primary_tab_id = Some(sec);
                next.secondary_tab_id = None;
            } else {
                next.primary_tab_id = remaining_tab_ids.first().cloned();
                next.secondary_tab_id = None;
            }
        } else {
            next.primary_tab_id = remaining_tab_ids.first().cloned();
            next.secondary_tab_id = None;
        }
    }

    if let Some(ref p) = next.primary_tab_id
        && !contains(p)
    {
        next.primary_tab_id = remaining_tab_ids.first().cloned();
    }
    if let Some(ref s) = next.secondary_tab_id {
        let same_as_primary = next
            .primary_tab_id
            .as_deref()
            .is_some_and(|p| p.eq_ignore_ascii_case(s));
        if !contains(s) || same_as_primary {
            next.secondary_tab_id = None;
        }
    }
    next.ratio = clamp_split_ratio(next.ratio);
    next
}

pub fn open_in_split(tab_id: &str, current: &SplitStateWire) -> SplitStateWire {
    let Some(ref primary) = current.primary_tab_id else {
        return current.clone();
    };
    if primary.eq_ignore_ascii_case(tab_id) {
        return current.clone();
    }
    SplitStateWire {
        primary_tab_id: Some(primary.clone()),
        secondary_tab_id: Some(tab_id.to_string()),
        ratio: clamp_split_ratio(current.ratio),
    }
}

pub fn swap_panes(current: &SplitStateWire) -> SplitStateWire {
    if !current.is_split() {
        return current.clone();
    }
    SplitStateWire {
        primary_tab_id: current.secondary_tab_id.clone(),
        secondary_tab_id: current.primary_tab_id.clone(),
        ratio: clamp_split_ratio(1.0 - current.ratio),
    }
}

pub fn is_secure_autofill_origin(url_string: &str) -> bool {
    let Some(parsed) = parse_url(url_string) else {
        return false;
    };
    let raw_host = parsed.host.to_lowercase();
    if raw_host.is_empty() {
        return false;
    }
    if parsed.scheme == "https" {
        return true;
    }
    if parsed.scheme == "http" {
        return matches!(
            raw_host.as_str(),
            "localhost" | "127.0.0.1" | "::1" | "[::1]"
        );
    }
    false
}

pub fn can_autofill(url_string: &str, has_only_secure_content: bool) -> bool {
    if !is_secure_autofill_origin(url_string) {
        return false;
    }
    let Some(parsed) = parse_url(url_string) else {
        return false;
    };
    if parsed.scheme == "https" {
        has_only_secure_content
    } else {
        true
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialWire {
    pub id: String,
    pub host: String,
    pub username: String,
    pub password: String,
    pub label: String,
    pub updated_at: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedCsvCredential {
    pub host: String,
    pub username: String,
    pub password: String,
    pub label: String,
}

fn parse_csv_rows(input: &str) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;

    while i < chars.len() {
        let ch = chars[i];
        if in_quotes {
            if ch == '"' {
                if i + 1 < chars.len() && chars[i + 1] == '"' {
                    field.push('"');
                    i += 2;
                    continue;
                }
                in_quotes = false;
            } else {
                field.push(ch);
            }
        } else if ch == '"' {
            in_quotes = true;
        } else if ch == ',' {
            row.push(std::mem::take(&mut field));
        } else if ch == '\r' {
            if i + 1 < chars.len() && chars[i + 1] == '\n' {
                i += 1;
            }
            row.push(std::mem::take(&mut field));
            if !row.iter().all(|s| s.is_empty()) {
                rows.push(std::mem::take(&mut row));
            } else {
                row.clear();
            }
        } else if ch == '\n' {
            row.push(std::mem::take(&mut field));
            if !row.iter().all(|s| s.is_empty()) {
                rows.push(std::mem::take(&mut row));
            } else {
                row.clear();
            }
        } else {
            field.push(ch);
        }
        i += 1;
    }

    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        if !row.iter().all(|s| s.is_empty()) {
            rows.push(row);
        }
    }
    rows
}

pub fn parse_apple_passwords_csv(csv: &str) -> Vec<ParsedCsvCredential> {
    let rows = parse_csv_rows(csv);
    let Some(header) = rows.first() else {
        return Vec::new();
    };
    let norm: Vec<String> = header.iter().map(|s| s.trim().to_lowercase()).collect();
    let title_idx = norm.iter().position(|s| s == "title");
    let url_idx = norm
        .iter()
        .position(|s| s == "url")
        .or_else(|| norm.iter().position(|s| s == "website"));
    let user_idx = norm
        .iter()
        .position(|s| s == "username")
        .or_else(|| norm.iter().position(|s| s == "login"));
    let pass_idx = norm.iter().position(|s| s == "password");
    let (Some(url_idx), Some(user_idx), Some(pass_idx)) = (url_idx, user_idx, pass_idx) else {
        return Vec::new();
    };
    let required_len = url_idx.max(user_idx).max(pass_idx) + 1;

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for row in rows.iter().skip(1) {
        if row.len() < required_len {
            continue;
        }
        let raw_url = row[url_idx].trim();
        let username = row[user_idx].trim();
        let password = &row[pass_idx];
        if raw_url.is_empty() || username.is_empty() || password.is_empty() {
            continue;
        }
        let Some(host) = normalize_host(raw_url) else {
            continue;
        };
        let dedupe_key = format!("{host}|{}", username.to_lowercase());
        if !seen.insert(dedupe_key) {
            continue;
        }
        let label = title_idx
            .and_then(|idx| row.get(idx))
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or(&host)
            .to_string();
        out.push(ParsedCsvCredential {
            host,
            username: username.to_string(),
            password: password.clone(),
            label,
        });
    }
    out
}

pub fn matching_credentials(
    url_string: &str,
    credentials: &[CredentialWire],
) -> Vec<CredentialWire> {
    if !is_secure_autofill_origin(url_string) {
        return Vec::new();
    }
    let Some(page_url) = parse_url(url_string) else {
        return Vec::new();
    };
    let Some(page_host) = normalize_host_psl(url_string) else {
        return Vec::new();
    };
    let page_registrable = registrable_domain(&page_host);

    let mut exact: Vec<CredentialWire> = Vec::new();
    let mut related: Vec<CredentialWire> = Vec::new();

    for cred in credentials {
        if cred.host.contains("://") {
            let Some(cred_url) = parse_url(cred.host.trim()) else {
                continue;
            };
            if cred_url.scheme != "https" && cred_url.scheme != "http" {
                continue;
            }
            if cred_url.scheme == "https" && page_url.scheme != "https" {
                continue;
            }
        }

        let Some(cred_host) = normalize_host_psl(&cred.host) else {
            continue;
        };
        if cred_host == page_host {
            exact.push(cred.clone());
        } else if let (Some(pr), Some(cr)) = (&page_registrable, registrable_domain(&cred_host))
            && cr == *pr
        {
            related.push(cred.clone());
        }
    }

    exact.sort_by(|a, b| b.updated_at.total_cmp(&a.updated_at));
    related.sort_by(|a, b| b.updated_at.total_cmp(&a.updated_at));
    exact.extend(related);
    exact
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingCredentialSave {
    pub host: String,
    pub username: String,
    pub password: String,
    pub existing_credential_id: Option<String>,
}

pub fn evaluate_save_prompt(
    url_string: &str,
    username: &str,
    password: &str,
    is_private: bool,
    autofill_enabled: bool,
    never_save_hosts: &[String],
    existing: &[CredentialWire],
) -> Option<PendingCredentialSave> {
    if !autofill_enabled || is_private || !is_secure_autofill_origin(url_string) {
        return None;
    }
    let host = normalize_host(url_string)?;
    let clean_user = username.trim();
    if clean_user.is_empty() || password.is_empty() {
        return None;
    }
    if never_save_hosts.iter().any(|e| is_covered(&host, e)) {
        return None;
    }

    if let Some(m) = existing.iter().find(|c| {
        normalize_host(&c.host).as_deref() == Some(host.as_str())
            && c.username.eq_ignore_ascii_case(clean_user)
    }) {
        if m.password == password {
            return None;
        }
        return Some(PendingCredentialSave {
            host,
            username: clean_user.to_string(),
            password: password.to_string(),
            existing_credential_id: Some(m.id.clone()),
        });
    }

    Some(PendingCredentialSave {
        host,
        username: clean_user.to_string(),
        password: password.to_string(),
        existing_credential_id: None,
    })
}

fn fill_random_bytes(buf: &mut [u8]) {
    if let Ok(mut f) = std::fs::File::open("/dev/urandom")
        && f.read_exact(buf).is_ok()
    {
        return;
    }
    // Fallback CSPRNG-style hash stream seeded with RandomState + wall clock.
    let mut counter: u64 = 0;
    let mut offset = 0usize;
    while offset < buf.len() {
        let mut h = RandomState::new().build_hasher();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        h.write_u128(nanos);
        h.write_u64(counter);
        let digest = Sha256::digest(h.finish().to_le_bytes());
        let take = (buf.len() - offset).min(digest.len());
        buf[offset..offset + take].copy_from_slice(&digest[..take]);
        offset += take;
        counter += 1;
    }
}

pub fn generate_strong_password(length: i64, include_symbols: bool) -> String {
    let clamped = length.clamp(12, 64) as usize;
    let upper = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
    let lower = b"abcdefghijkmnopqrstuvwxyz";
    let digits = b"23456789";
    let symbols = b"!@#$%^&*-_=+";

    let mut classes: Vec<&[u8]> = vec![upper, lower, digits];
    if include_symbols {
        classes.push(symbols);
    }
    let all_chars: Vec<u8> = classes.iter().flat_map(|c| c.iter().copied()).collect();

    let mut rng_buf = vec![0u8; clamped * 2 + 16];
    fill_random_bytes(&mut rng_buf);
    let mut r_idx = 0usize;
    let mut next_rand = |bound: usize| -> usize {
        let b = rng_buf.get(r_idx).copied().unwrap_or(0) as usize;
        r_idx = (r_idx + 1) % rng_buf.len();
        if bound == 0 { 0 } else { b % bound }
    };

    let mut chars: Vec<u8> = Vec::with_capacity(clamped);
    for class in &classes {
        let idx = next_rand(class.len());
        if let Some(&b) = class.get(idx) {
            chars.push(b);
        }
    }
    while chars.len() < clamped {
        let idx = next_rand(all_chars.len());
        if let Some(&b) = all_chars.get(idx) {
            chars.push(b);
        }
    }

    // Fisher-Yates shuffle
    for i in (1..chars.len()).rev() {
        let j = next_rand(i + 1);
        chars.swap(i, j);
    }
    String::from_utf8(chars).unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionManifestSummary {
    pub name: String,
    pub version: String,
    pub manifest_version: i64,
    pub description: String,
    pub permissions: Vec<String>,
    pub host_permissions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParseManifestResult {
    pub summary: Option<ExtensionManifestSummary>,
    pub error_kind: Option<String>,
    pub unsupported_version: Option<i64>,
}

pub fn parse_manifest(json_str: &str) -> ParseManifestResult {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(json_str) else {
        return ParseManifestResult {
            summary: None,
            error_kind: Some("invalid_json".to_string()),
            unsupported_version: None,
        };
    };
    let Some(obj) = val.as_object() else {
        return ParseManifestResult {
            summary: None,
            error_kind: Some("invalid_json".to_string()),
            unsupported_version: None,
        };
    };

    let raw_name = obj
        .get("name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if raw_name.is_empty() {
        return ParseManifestResult {
            summary: None,
            error_kind: Some("missing_name".to_string()),
            unsupported_version: None,
        };
    }

    let mv = match obj.get("manifest_version") {
        Some(v) if v.is_i64() => v.as_i64().unwrap_or(0),
        Some(v) if v.is_f64() => v.as_f64().map(|f| f as i64).unwrap_or(0),
        _ => {
            return ParseManifestResult {
                summary: None,
                error_kind: Some("unsupported_manifest_version".to_string()),
                unsupported_version: Some(0),
            };
        }
    };
    if mv != 2 && mv != 3 {
        return ParseManifestResult {
            summary: None,
            error_kind: Some("unsupported_manifest_version".to_string()),
            unsupported_version: Some(mv),
        };
    }

    let version = obj
        .get("version")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .unwrap_or("1.0")
        .to_string();
    let description = obj
        .get("description")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let permissions = obj
        .get("permissions")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let host_permissions = obj
        .get("host_permissions")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    ParseManifestResult {
        summary: Some(ExtensionManifestSummary {
            name: raw_name.to_string(),
            version,
            manifest_version: mv,
            description,
            permissions,
            host_permissions,
        }),
        error_kind: None,
        unsupported_version: None,
    }
}

// MARK: - Typed UniFFI Exports

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrProfileDefaults {
    pub name: String,
    pub icon: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BrSplitStateWire {
    pub primary_tab_id: Option<String>,
    pub secondary_tab_id: Option<String>,
    pub ratio: f64,
}

impl From<BrSplitStateWire> for SplitStateWire {
    fn from(v: BrSplitStateWire) -> Self {
        Self {
            primary_tab_id: v.primary_tab_id,
            secondary_tab_id: v.secondary_tab_id,
            ratio: v.ratio,
        }
    }
}

impl From<SplitStateWire> for BrSplitStateWire {
    fn from(v: SplitStateWire) -> Self {
        Self {
            primary_tab_id: v.primary_tab_id,
            secondary_tab_id: v.secondary_tab_id,
            ratio: v.ratio,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrTabOrderItem {
    pub is_pinned: bool,
    pub group_id: Option<String>,
}

impl From<BrTabOrderItem> for TabOrderItem {
    fn from(v: BrTabOrderItem) -> Self {
        Self {
            is_pinned: v.is_pinned,
            group_id: v.group_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BrCredentialWire {
    pub id: String,
    pub host: String,
    pub username: String,
    pub password: String,
    pub label: String,
    pub updated_at: f64,
}

impl From<BrCredentialWire> for CredentialWire {
    fn from(v: BrCredentialWire) -> Self {
        Self {
            id: v.id,
            host: v.host,
            username: v.username,
            password: v.password,
            label: v.label,
            updated_at: v.updated_at,
        }
    }
}

impl From<CredentialWire> for BrCredentialWire {
    fn from(v: CredentialWire) -> Self {
        Self {
            id: v.id,
            host: v.host,
            username: v.username,
            password: v.password,
            label: v.label,
            updated_at: v.updated_at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrParsedCredentialRow {
    pub host: String,
    pub username: String,
    pub password: String,
    pub label: String,
}

impl From<ParsedCsvCredential> for BrParsedCredentialRow {
    fn from(v: ParsedCsvCredential) -> Self {
        Self {
            host: v.host,
            username: v.username,
            password: v.password,
            label: v.label,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrPendingCredentialSave {
    pub host: String,
    pub username: String,
    pub password: String,
    pub existing_credential_id: Option<String>,
}

impl From<PendingCredentialSave> for BrPendingCredentialSave {
    fn from(v: PendingCredentialSave) -> Self {
        Self {
            host: v.host,
            username: v.username,
            password: v.password,
            existing_credential_id: v.existing_credential_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrExtensionManifestSummary {
    pub name: String,
    pub version: String,
    pub raw_manifest_version: i64,
    pub description: String,
    pub permissions: Vec<String>,
    pub host_permissions: Vec<String>,
}

impl From<ExtensionManifestSummary> for BrExtensionManifestSummary {
    fn from(v: ExtensionManifestSummary) -> Self {
        Self {
            name: v.name,
            version: v.version,
            raw_manifest_version: v.manifest_version,
            description: v.description,
            permissions: v.permissions,
            host_permissions: v.host_permissions,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrParseManifestResult {
    pub summary: Option<BrExtensionManifestSummary>,
    pub error_kind: Option<String>,
    pub unsupported_version: Option<i64>,
}

#[uniffi::export]
pub fn br_tier2_profile_defaults(
    name: String,
    icon: String,
    existing_count: i64,
) -> BrProfileDefaults {
    let count = usize::try_from(existing_count).unwrap_or(0);
    let (resolved_name, resolved_icon) = profile_defaults(&name, &icon, count);
    BrProfileDefaults {
        name: resolved_name,
        icon: resolved_icon,
    }
}

#[uniffi::export]
pub fn br_tier2_can_delete_profile(id: String, profile_ids: Vec<String>) -> bool {
    can_delete_profile(&id, &profile_ids)
}

#[uniffi::export]
pub fn br_tier2_clamp_split_ratio(ratio: f64) -> f64 {
    clamp_split_ratio(ratio)
}

#[uniffi::export]
pub fn br_tier2_move_indices(ids: Vec<String>, source_id: String, target_id: String) -> Vec<i64> {
    move_indices(&ids, &source_id, &target_id)
        .into_iter()
        .map(|i| i64::try_from(i).unwrap_or(0))
        .collect()
}

#[uniffi::export]
pub fn br_tier2_tab_group_display_order(
    tabs: Vec<BrTabOrderItem>,
    group_ids: Vec<String>,
) -> Vec<i64> {
    let internal: Vec<TabOrderItem> = tabs.into_iter().map(Into::into).collect();
    tab_group_display_order(&internal, &group_ids)
        .into_iter()
        .map(|i| i64::try_from(i).unwrap_or(0))
        .collect()
}

#[uniffi::export]
pub fn br_tier2_reconcile_split_after_close(
    closed_tab_id: String,
    state: BrSplitStateWire,
    remaining_tab_ids: Vec<String>,
) -> BrSplitStateWire {
    let internal: SplitStateWire = state.into();
    reconcile_split_after_close(&closed_tab_id, &internal, &remaining_tab_ids).into()
}

#[uniffi::export]
pub fn br_tier2_open_in_split(tab_id: String, current: BrSplitStateWire) -> BrSplitStateWire {
    let internal: SplitStateWire = current.into();
    open_in_split(&tab_id, &internal).into()
}

#[uniffi::export]
pub fn br_tier2_swap_panes(current: BrSplitStateWire) -> BrSplitStateWire {
    let internal: SplitStateWire = current.into();
    swap_panes(&internal).into()
}

#[uniffi::export]
pub fn br_tier2_is_secure_autofill_origin(url_string: String) -> bool {
    is_secure_autofill_origin(&url_string)
}

#[uniffi::export]
pub fn br_tier2_can_autofill(url_string: String, has_only_secure_content: bool) -> bool {
    can_autofill(&url_string, has_only_secure_content)
}

#[uniffi::export]
pub fn br_tier2_parse_apple_passwords_csv(csv: String) -> Vec<BrParsedCredentialRow> {
    parse_apple_passwords_csv(&csv)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn br_tier2_domain_group(raw_host: String) -> String {
    domain_group(&raw_host)
}

#[uniffi::export]
pub fn br_tier2_matching_credentials(
    url_string: String,
    credentials: Vec<BrCredentialWire>,
) -> Vec<BrCredentialWire> {
    let internal: Vec<CredentialWire> = credentials.into_iter().map(Into::into).collect();
    matching_credentials(&url_string, &internal)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn br_tier2_evaluate_save_prompt(
    url_string: String,
    username: String,
    password: String,
    is_private: bool,
    autofill_enabled: bool,
    never_save_hosts: Vec<String>,
    existing: Vec<BrCredentialWire>,
) -> Option<BrPendingCredentialSave> {
    let internal: Vec<CredentialWire> = existing.into_iter().map(Into::into).collect();
    evaluate_save_prompt(
        &url_string,
        &username,
        &password,
        is_private,
        autofill_enabled,
        &never_save_hosts,
        &internal,
    )
    .map(Into::into)
}

#[uniffi::export]
pub fn br_tier2_generate_strong_password(length: i64, include_symbols: bool) -> String {
    generate_strong_password(length, include_symbols)
}

#[uniffi::export]
pub fn br_tier2_parse_manifest(json_str: String) -> BrParseManifestResult {
    let res = parse_manifest(&json_str);
    BrParseManifestResult {
        summary: res.summary.map(Into::into),
        error_kind: res.error_kind,
        unsupported_version: res.unsupported_version,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProfileDefaultsReq {
    name: String,
    icon: String,
    existing_count: usize,
}

#[derive(Serialize)]
struct ProfileDefaultsResp {
    name: String,
    icon: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CanDeleteProfileReq {
    id: String,
    profile_ids: Vec<String>,
}

#[derive(Deserialize)]
struct RatioReq {
    ratio: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MoveReq {
    ids: Vec<String>,
    source_id: String,
    target_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TabGroupOrderReq {
    tabs: Vec<TabOrderItem>,
    group_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReconcileSplitReq {
    closed_tab_id: String,
    state: SplitStateWire,
    remaining_tab_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenInSplitReq {
    tab_id: String,
    current: SplitStateWire,
}

#[derive(Deserialize)]
struct SwapPanesReq {
    current: SplitStateWire,
}

#[derive(Deserialize)]
struct StringReq {
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CanAutofillReq {
    url_string: String,
    has_only_secure_content: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MatchingCredsReq {
    url_string: String,
    credentials: Vec<CredentialWire>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvaluateSaveReq {
    url_string: String,
    username: String,
    password: String,
    is_private: bool,
    autofill_enabled: bool,
    never_save_hosts: Vec<String>,
    existing: Vec<CredentialWire>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GenPasswordReq {
    length: i64,
    include_symbols: bool,
}

#[derive(Serialize)]
struct BoolResp {
    value: bool,
}

#[derive(Serialize)]
struct FloatResp {
    value: f64,
}

#[derive(Serialize)]
struct StringResp {
    value: String,
}

#[derive(Serialize)]
struct IndicesResp {
    indices: Vec<usize>,
}

#[derive(Serialize)]
struct SavePromptResp {
    prompt: Option<PendingCredentialSave>,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "tier2.profile_defaults" => {
            let req: ProfileDefaultsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let (name, icon) = profile_defaults(&req.name, &req.icon, req.existing_count);
            serde_json::to_string(&ProfileDefaultsResp { name, icon }).map_err(|e| e.to_string())
        }
        "tier2.can_delete_profile" => {
            let req: CanDeleteProfileReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: can_delete_profile(&req.id, &req.profile_ids),
            })
            .map_err(|e| e.to_string())
        }
        "tier2.clamp_split_ratio" => {
            let req: RatioReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&FloatResp {
                value: clamp_split_ratio(req.ratio),
            })
            .map_err(|e| e.to_string())
        }
        "tier2.move_indices" => {
            let req: MoveReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&IndicesResp {
                indices: move_indices(&req.ids, &req.source_id, &req.target_id),
            })
            .map_err(|e| e.to_string())
        }
        "tier2.tab_group_display_order" => {
            let req: TabGroupOrderReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&IndicesResp {
                indices: tab_group_display_order(&req.tabs, &req.group_ids),
            })
            .map_err(|e| e.to_string())
        }
        "tier2.reconcile_split_after_close" => {
            let req: ReconcileSplitReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&reconcile_split_after_close(
                &req.closed_tab_id,
                &req.state,
                &req.remaining_tab_ids,
            ))
            .map_err(|e| e.to_string())
        }
        "tier2.open_in_split" => {
            let req: OpenInSplitReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&open_in_split(&req.tab_id, &req.current))
                .map_err(|e| e.to_string())
        }
        "tier2.swap_panes" => {
            let req: SwapPanesReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&swap_panes(&req.current)).map_err(|e| e.to_string())
        }
        "tier2.is_secure_autofill_origin" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: is_secure_autofill_origin(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "tier2.can_autofill" => {
            let req: CanAutofillReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: can_autofill(&req.url_string, req.has_only_secure_content),
            })
            .map_err(|e| e.to_string())
        }
        "tier2.parse_apple_passwords_csv" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&parse_apple_passwords_csv(&req.value)).map_err(|e| e.to_string())
        }
        "tier2.domain_group" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: domain_group(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "tier2.matching_credentials" => {
            let req: MatchingCredsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&matching_credentials(&req.url_string, &req.credentials))
                .map_err(|e| e.to_string())
        }
        "tier2.evaluate_save_prompt" => {
            let req: EvaluateSaveReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&SavePromptResp {
                prompt: evaluate_save_prompt(
                    &req.url_string,
                    &req.username,
                    &req.password,
                    req.is_private,
                    req.autofill_enabled,
                    &req.never_save_hosts,
                    &req.existing,
                ),
            })
            .map_err(|e| e.to_string())
        }
        "tier2.generate_strong_password" => {
            let req: GenPasswordReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: generate_strong_password(req.length, req.include_symbols),
            })
            .map_err(|e| e.to_string())
        }
        "tier2.parse_manifest" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&parse_manifest(&req.value)).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown tier2 op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn psl_isolates_multi_tenant_and_international_domains() {
        assert_eq!(domain_group("accounts.github.com"), "github.com");
        assert_eq!(domain_group("login.bbc.co.uk"), "bbc.co.uk");
        assert_eq!(domain_group("alice.github.io"), "alice.github.io");
        assert_eq!(domain_group("sub.alice.github.io"), "alice.github.io");
        assert_eq!(domain_group("evil.github.io"), "evil.github.io");
        assert_eq!(domain_group("app.bank.co.in"), "bank.co.in");
        assert_eq!(domain_group("a.ts.net"), "a.ts.net");
        assert_eq!(domain_group("a.supabase.co"), "a.supabase.co");
        assert_eq!(domain_group("app1.localhost"), "app1.localhost");
        assert_eq!(domain_group("printer.local"), "printer.local");
        assert_eq!(domain_group("[::1]:8080"), "::1");
        assert_eq!(domain_group("github.io"), "github.io");
        assert_eq!(registrable_domain("github.io"), None);
    }

    #[test]
    fn csv_parsing_and_password_gen_and_manifest() {
        let csv = "Title,URL,Username,Password,Notes\nGitHub,https://github.com/login,liam@example.com,\"s3cr3t,pass\",work\nLinear,https://linear.app,liam,\"another\"\"pass\",\nDuplicate,https://github.com,liam@example.com,ignored,\n";
        let creds = parse_apple_passwords_csv(csv);
        assert_eq!(creds.len(), 2);
        assert_eq!(creds[0].password, "s3cr3t,pass");
        assert_eq!(creds[1].password, "another\"pass");

        let pw = generate_strong_password(24, true);
        assert_eq!(pw.len(), 24);
        assert!(pw.chars().any(|c| c.is_ascii_uppercase()));
        assert!(pw.chars().any(|c| c.is_ascii_lowercase()));
        assert!(pw.chars().any(|c| c.is_ascii_digit()));

        let ok = parse_manifest(r#"{"manifest_version":3,"name":"Dark Reader","version":"4.9.1"}"#);
        assert_eq!(ok.summary.unwrap().name, "Dark Reader");

        let bad = parse_manifest(r#"{"manifest_version":1,"name":"Old"}"#);
        assert_eq!(
            bad.error_kind.as_deref(),
            Some("unsupported_manifest_version")
        );
        assert_eq!(bad.unsupported_version, Some(1));
    }
}
