//! MicroVM dynamic dependencies, capability approvals, shared Nix cache display,
//! and settled receipt placement (`VMDepsLogic.swift`).

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::util::parse_iso8601_to_unix_ms;

pub fn format_bytes(bytes: i64) -> String {
    if bytes <= 0 {
        return "0 B".to_string();
    }
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut val = bytes as f64;
    let mut idx = 0usize;
    while val >= 1024.0 && idx + 1 < units.len() {
        val /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        return format!("{bytes} B");
    }
    let unit = units.get(idx).copied().unwrap_or("TB");
    if val >= 100.0 {
        format!("{val:.0} {unit}")
    } else {
        format!("{val:.1} {unit}")
    }
}

pub fn format_hit_rate(hits: i64, misses: i64) -> String {
    let total = hits + misses;
    if total <= 0 {
        return "\u{2014}".to_string();
    }
    let pct = ((hits as f64 / total as f64) * 100.0).round() as i64;
    format!("{pct}%")
}

pub fn bucket_label(kind: &str) -> String {
    match kind {
        "nix" => "Nix store".to_string(),
        "oci" => "OCI images".to_string(),
        "gomod" => "Go modules".to_string(),
        "npm" => "npm cache".to_string(),
        "crates" => "Cargo crates".to_string(),
        "build" => "Rust build cache".to_string(),
        "git" => "Git mirrors".to_string(),
        other => other.to_ascii_uppercase(),
    }
}

pub fn capability_info(capability: &str) -> (String, String, &'static str, &'static str) {
    match capability {
        "vm:docker" => (
            "Sandboxed Docker".to_string(),
            "Docker".to_string(),
            "shippingbox",
            "Starts a per-turn filtered Docker API proxy (no privileged containers, no host mounts, torn down when the turn ends).",
        ),
        "vm:unfree" => (
            "Unfree Nix packages".to_string(),
            "Unfree".to_string(),
            "exclamationmark.shield",
            "Allows proprietary nixpkgs attributes (NIXPKGS_ALLOW_UNFREE=1) inside this microVM.",
        ),
        "vm:mac" => (
            "macOS guest VM".to_string(),
            "macOS VM".to_string(),
            "desktopcomputer",
            "Allows running builds/tests in the offline macOS guest VM via the mac CLI.",
        ),
        other => (
            other.to_string(),
            other.to_string(),
            "cpu",
            "Enables an opt-in microVM runtime capability.",
        ),
    }
}

pub fn normalize_nix_attr(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let s = trimmed.strip_prefix("nixpkgs#").unwrap_or(trimmed);
    if s.is_empty() || s.len() > 128 {
        return None;
    }
    if s.contains("..") || s.starts_with('-') {
        return None;
    }
    if !s
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'.' | b'-'))
    {
        return None;
    }
    Some(s.to_string())
}

pub fn short_flake_rev(flake_ref: &str) -> String {
    let trimmed = flake_ref.trim();
    if let Some(last) = trimmed.split('/').rfind(|s| !s.is_empty())
        && last.chars().count() >= 7
    {
        return last.chars().take(10).collect();
    }
    trimmed.to_string()
}

pub fn cadence_label(days: i64) -> String {
    match days {
        7 => "Weekly".to_string(),
        14 => "Bi-weekly".to_string(),
        30 => "Monthly".to_string(),
        d if d <= 1 => "Daily".to_string(),
        d => format!("Every {d} days"),
    }
}

fn relative_age(raw: &str, now_epoch_ms: i64) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let ts_ms = parse_iso8601_to_unix_ms(trimmed)?;
    let elapsed_secs = ((now_epoch_ms - ts_ms) as f64 / 1000.0).max(0.0);
    if elapsed_secs < 60.0 {
        return Some("just now".to_string());
    }
    if elapsed_secs < 3600.0 {
        return Some(format!("{}m ago", (elapsed_secs / 60.0) as i64));
    }
    if elapsed_secs < 86_400.0 {
        return Some(format!("{}h ago", (elapsed_secs / 3600.0) as i64));
    }
    Some(format!("{}d ago", (elapsed_secs / 86_400.0) as i64))
}

pub fn pin_status_summary(
    auto_update: bool,
    refresh_interval_days: i64,
    pinned_at: Option<&str>,
    now_epoch_ms: i64,
) -> String {
    let age = pinned_at.and_then(|raw| relative_age(raw, now_epoch_ms));
    if auto_update {
        let cadence = cadence_label(refresh_interval_days).to_ascii_lowercase();
        return match age {
            Some(a) => format!("Auto-updates {cadence} · checked {a}"),
            None => format!("Auto-updates {cadence} · pending first Hydra check"),
        };
    }
    match age {
        Some(a) => format!("Manual pin · auto-update paused · pinned {a}"),
        None => "Manual pin · auto-update paused".to_string(),
    }
}

pub fn job_display_title(op: &str, target: &str) -> String {
    if op == "prewarm_package" {
        let pkgs: Vec<&str> = target
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if pkgs.is_empty() {
            return "Pre-warm toolbox".to_string();
        }
        if pkgs.len() == 1
            && let Some(&first) = pkgs.first()
        {
            return format!("Pre-warm {first}");
        }
        let preview: Vec<&str> = pkgs.iter().take(3).copied().collect();
        let suffix = if pkgs.len() > 3 {
            format!(", +{}", pkgs.len() - 3)
        } else {
            String::new()
        };
        return format!(
            "Pre-warm {} toolbox pkgs ({}{suffix})",
            pkgs.len(),
            preview.join(", ")
        );
    }
    if op == "prune_storage" {
        let label = match target {
            "" | "idle_vm_disks" => "idle VM disks",
            "legacy_macos" => "legacy macOS VM disks",
            "mac_sandbox" => "macOS sandbox staging",
            "orphans" => "orphaned run dirs",
            other => other,
        };
        return format!("Prune {label}");
    }
    let tgt = if target.is_empty() { "all" } else { target };
    format!("Prune {tgt}")
}

pub fn scope_badge(scope: &str) -> String {
    match scope {
        "once" | "chat" => "This chat".to_string(),
        "repo" => "Repo recipe".to_string(),
        "space" => "Space toolchain".to_string(),
        "always" => "Workspace toolbox".to_string(),
        "toolbox" => "Toolbox cache".to_string(),
        "auto" => "Auto-allowed".to_string(),
        "persona" => "Persona default".to_string(),
        "deny" => "Denied".to_string(),
        other => other.to_string(),
    }
}

pub fn format_duration(ms: Option<i64>) -> Option<String> {
    let ms = ms.filter(|&v| v > 0)?;
    if ms < 1000 {
        return Some(format!("{ms}ms"));
    }
    let secs = ms as f64 / 1000.0;
    if secs < 60.0 {
        return Some(format!("{secs:.1}s"));
    }
    let total_secs = secs as i64;
    let mins = total_secs / 60;
    let rem = total_secs % 60;
    Some(format!("{mins}m {rem}s"))
}

fn deduplicated_tail(ids: &[String], limit: usize) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut unique: Vec<String> = Vec::new();
    for raw in ids {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            unique.push(trimmed.to_string());
        }
    }
    if unique.len() > limit {
        let start = unique.len() - limit;
        unique
            .get(start..)
            .map(<[String]>::to_vec)
            .unwrap_or(unique)
    } else {
        unique
    }
}

pub fn parse_dismissed_receipt_ids(raw: Option<&str>) -> Vec<String> {
    let Some(raw) = raw.filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let Ok(ids) = serde_json::from_str::<Vec<String>>(raw) else {
        return Vec::new();
    };
    deduplicated_tail(&ids, 500)
}

pub fn encode_dismissed_receipt_ids(ids: &[String], limit: i64) -> String {
    let bounded = deduplicated_tail(ids, limit.max(1) as usize);
    serde_json::to_string(&bounded).unwrap_or_else(|_| "[]".to_string())
}

pub fn adding_dismissed_receipt_id(id: &str, existing: &[String], limit: i64) -> Vec<String> {
    let cap = limit.max(1) as usize;
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return deduplicated_tail(existing, cap);
    }
    let mut next: Vec<String> = existing
        .iter()
        .filter(|item| item.as_str() != trimmed)
        .cloned()
        .collect();
    next.push(trimmed.to_string());
    deduplicated_tail(&next, cap)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnTlVmSettledRequest {
    pub id: String,
    pub state: String,
    pub created_at: String,
    #[serde(default)]
    pub completed_at: Option<String>,
    #[serde(default)]
    pub run_id: Option<String>,
}

pub type SettledRequestInput = EnTlVmSettledRequest;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnTlVmAnchorMessage {
    pub id: String,
    pub is_user: bool,
    pub is_assistant: bool,
    pub created_at: String,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub turn_seq: Option<i64>,
}

pub type AnchorMessageInput = EnTlVmAnchorMessage;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlacedReceiptIds {
    pub by_message: BTreeMap<String, Vec<String>>,
    pub after_message: BTreeMap<String, Vec<String>>,
    pub live: Vec<String>,
    pub trailing: Vec<String>,
}

pub fn place_settled_requests(
    requests: &[SettledRequestInput],
    messages: &[AnchorMessageInput],
    dismissed_ids: &[String],
    running: bool,
    current_run_id: Option<&str>,
    has_more: bool,
) -> PlacedReceiptIds {
    let mut placed = PlacedReceiptIds {
        by_message: BTreeMap::new(),
        after_message: BTreeMap::new(),
        live: Vec::new(),
        trailing: Vec::new(),
    };

    let dismissed: HashSet<&str> = dismissed_ids.iter().map(String::as_str).collect();
    let mut settled: Vec<&SettledRequestInput> = requests
        .iter()
        .filter(|r| {
            matches!(r.state.as_str(), "installed" | "denied" | "failed")
                && !dismissed.contains(r.id.as_str())
        })
        .collect();

    if settled.is_empty() {
        return placed;
    }

    settled.sort_by(|lhs, rhs| {
        let ld = parse_iso8601_to_unix_ms(&lhs.created_at).unwrap_or(i64::MIN);
        let rd = parse_iso8601_to_unix_ms(&rhs.created_at).unwrap_or(i64::MIN);
        ld.cmp(&rd).then_with(|| lhs.id.cmp(&rhs.id))
    });

    let message_dates: Vec<Option<i64>> = messages
        .iter()
        .map(|m| parse_iso8601_to_unix_ms(&m.created_at))
        .collect();
    let first_at = message_dates.first().copied().flatten();
    let last_at = message_dates.last().copied().flatten();

    for request in settled {
        let request_at = parse_iso8601_to_unix_ms(&request.created_at).or_else(|| {
            request
                .completed_at
                .as_deref()
                .and_then(parse_iso8601_to_unix_ms)
        });

        if has_more
            && let (Some(fa), Some(ra)) = (first_at, request_at)
            && ra < fa
        {
            continue;
        }

        let after_last = if let Some(la) = last_at {
            if messages.is_empty() {
                true
            } else {
                request_at.is_some_and(|ra| ra >= la)
            }
        } else {
            true
        };

        if running
            && (request.run_id.is_none() || request.run_id.as_deref() == current_run_id)
            && after_last
        {
            placed.live.push(request.id.clone());
            continue;
        }

        let Some(ra) = request_at else {
            placed.trailing.push(request.id.clone());
            continue;
        };
        let Some(idx) = message_dates
            .iter()
            .position(|md| md.is_some_and(|d| d >= ra))
        else {
            placed.trailing.push(request.id.clone());
            continue;
        };

        let Some(anchor) = messages.get(idx) else {
            placed.trailing.push(request.id.clone());
            continue;
        };

        if !anchor.is_user {
            let mut end = idx;
            if anchor.is_assistant
                && let Some(run_id) = anchor.run_id.as_deref()
            {
                while let Some(next_msg) = messages.get(end + 1) {
                    if next_msg.is_assistant
                        && next_msg.run_id.as_deref() == Some(run_id)
                        && next_msg.turn_seq == anchor.turn_seq
                    {
                        end += 1;
                    } else {
                        break;
                    }
                }
            }
            if let Some(target) = messages.get(end) {
                placed
                    .by_message
                    .entry(target.id.clone())
                    .or_default()
                    .push(request.id.clone());
            }
            continue;
        }

        if idx == 0 {
            if let Some(first) = messages.first() {
                placed
                    .after_message
                    .entry(first.id.clone())
                    .or_default()
                    .push(request.id.clone());
            }
        } else if let Some(prev) = messages.get(idx - 1) {
            if !prev.is_user {
                placed
                    .by_message
                    .entry(prev.id.clone())
                    .or_default()
                    .push(request.id.clone());
            } else {
                placed
                    .after_message
                    .entry(prev.id.clone())
                    .or_default()
                    .push(request.id.clone());
            }
        }
    }

    placed
}

pub fn cache_state_label(raw: Option<&str>) -> Option<&'static str> {
    match raw?.trim().to_ascii_lowercase().as_str() {
        "hit" => Some("cached"),
        "miss" => Some("fetch"),
        _ => None,
    }
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => {
            let mut out = String::with_capacity(s.len());
            for up in first.to_uppercase() {
                out.push(up);
            }
            for ch in chars {
                for low in ch.to_lowercase() {
                    out.push(low);
                }
            }
            out
        }
        None => String::new(),
    }
}

pub fn receipt_verb(kind: &str, state: &str) -> String {
    if kind == "capability" {
        match state {
            "installed" => "Enabled".to_string(),
            "denied" => "Declined".to_string(),
            "failed" => "Failed".to_string(),
            other => capitalize_first(other),
        }
    } else if kind == "space_packages" {
        match state {
            "installed" => "Saved".to_string(),
            "denied" => "Declined".to_string(),
            "failed" => "Failed".to_string(),
            other => capitalize_first(other),
        }
    } else {
        match state {
            "installed" => "Installed".to_string(),
            "denied" => "Declined".to_string(),
            "failed" => "Failed".to_string(),
            other => capitalize_first(other),
        }
    }
}

pub fn receipt_subject(kind: &str, capability: &str, packages: &[String]) -> String {
    if kind == "capability" {
        return capability_info(capability).1;
    }
    match (packages.first(), packages.get(1)) {
        (None, _) => {
            if kind == "space_packages" {
                "space packages".to_string()
            } else {
                "package".to_string()
            }
        }
        (Some(p0), None) => p0.clone(),
        (Some(p0), Some(p1)) if packages.len() == 2 => format!("{p0}, {p1}"),
        (Some(p0), Some(p1)) => format!("{p0}, {p1} +{}", packages.len() - 2),
    }
}

pub fn receipt_cache_summary(
    kind: &str,
    state: &str,
    cache_hits: Option<i64>,
    cache_misses: Option<i64>,
    package_cache_states: &[Option<String>],
) -> Option<&'static str> {
    if kind != "nix_packages" || state != "installed" {
        return None;
    }
    if cache_misses.unwrap_or(0) > 0 {
        return Some("fetch");
    }
    if cache_hits.unwrap_or(0) > 0 {
        return Some("cached");
    }
    let labels: Vec<&'static str> = package_cache_states
        .iter()
        .filter_map(|s| cache_state_label(s.as_deref()))
        .collect();
    if labels.contains(&"fetch") {
        return Some("fetch");
    }
    if labels.contains(&"cached") {
        return Some("cached");
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub fn receipt_meta_summary(
    kind: &str,
    state: &str,
    decision_scope: &str,
    duration_ms: Option<i64>,
    cache_hits: Option<i64>,
    cache_misses: Option<i64>,
    package_cache_states: &[Option<String>],
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(cache) =
        receipt_cache_summary(kind, state, cache_hits, cache_misses, package_cache_states)
    {
        parts.push(cache.to_string());
    }
    let scope = scope_badge(decision_scope);
    if !scope.is_empty() && state != "denied" {
        parts.push(scope);
    }
    if let Some(dur) = format_duration(duration_ms) {
        parts.push(dur);
    }
    parts.join(" · ")
}

pub fn header_pill_label(
    package_count: usize,
    capability_values: &[String],
    pending_count: usize,
) -> Option<String> {
    if package_count == 0 && capability_values.is_empty() && pending_count == 0 {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    if package_count > 0 {
        parts.push(if package_count == 1 {
            "1 pkg".to_string()
        } else {
            format!("{package_count} pkgs")
        });
    }
    if !capability_values.is_empty() {
        let caps: Vec<String> = capability_values
            .iter()
            .map(|c| capability_info(c).1)
            .collect();
        parts.push(caps.join(" + "));
    }
    if parts.is_empty() && pending_count > 0 {
        parts.push(if pending_count == 1 {
            "1 pending".to_string()
        } else {
            format!("{pending_count} pending")
        });
    }
    Some(format!("microVM · {}", parts.join(" · ")))
}

// --- Typed UniFFI exports ---

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnTlVmCapabilityInfo {
    pub label: String,
    pub short_badge: String,
    pub icon: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnTlVmPlacedReceiptIds {
    pub by_message: HashMap<String, Vec<String>>,
    pub after_message: HashMap<String, Vec<String>>,
    pub live: Vec<String>,
    pub trailing: Vec<String>,
}

#[uniffi::export]
pub fn en_tl_vm_format_bytes(bytes: i64) -> String {
    format_bytes(bytes)
}

#[uniffi::export]
pub fn en_tl_vm_format_hit_rate(hits: i64, misses: i64) -> String {
    format_hit_rate(hits, misses)
}

#[uniffi::export]
pub fn en_tl_vm_bucket_label(kind: String) -> String {
    bucket_label(&kind)
}

#[uniffi::export]
pub fn en_tl_vm_capability_info(capability: String) -> EnTlVmCapabilityInfo {
    let (label, short_badge, icon, description) = capability_info(&capability);
    EnTlVmCapabilityInfo {
        label,
        short_badge,
        icon: icon.to_string(),
        description: description.to_string(),
    }
}

#[uniffi::export]
pub fn en_tl_vm_normalize_nix_attr(raw: String) -> Option<String> {
    normalize_nix_attr(&raw)
}

#[uniffi::export]
pub fn en_tl_vm_short_flake_rev(flake_ref: String) -> String {
    short_flake_rev(&flake_ref)
}

#[uniffi::export]
pub fn en_tl_vm_cadence_label(days: i64) -> String {
    cadence_label(days)
}

#[uniffi::export]
pub fn en_tl_vm_pin_status_summary(
    auto_update: bool,
    refresh_interval_days: i64,
    pinned_at: Option<String>,
    now_epoch_ms: i64,
) -> String {
    pin_status_summary(
        auto_update,
        refresh_interval_days,
        pinned_at.as_deref(),
        now_epoch_ms,
    )
}

#[uniffi::export]
pub fn en_tl_vm_job_display_title(op: String, target: String) -> String {
    job_display_title(&op, &target)
}

#[uniffi::export]
pub fn en_tl_vm_scope_badge(scope: String) -> String {
    scope_badge(&scope)
}

#[uniffi::export]
pub fn en_tl_vm_format_duration(ms: Option<i64>) -> Option<String> {
    format_duration(ms)
}

#[uniffi::export]
pub fn en_tl_vm_parse_dismissed_receipt_ids(raw: Option<String>) -> Vec<String> {
    parse_dismissed_receipt_ids(raw.as_deref())
}

#[uniffi::export]
pub fn en_tl_vm_encode_dismissed_receipt_ids(ids: Vec<String>, limit: i64) -> String {
    encode_dismissed_receipt_ids(&ids, limit)
}

#[uniffi::export]
pub fn en_tl_vm_adding_dismissed_receipt_id(
    id: String,
    existing: Vec<String>,
    limit: i64,
) -> Vec<String> {
    adding_dismissed_receipt_id(&id, &existing, limit)
}

#[uniffi::export]
pub fn en_tl_vm_place_settled_requests(
    requests: Vec<EnTlVmSettledRequest>,
    messages: Vec<EnTlVmAnchorMessage>,
    dismissed_ids: Vec<String>,
    running: bool,
    current_run_id: Option<String>,
    has_more: bool,
) -> EnTlVmPlacedReceiptIds {
    let out = place_settled_requests(
        &requests,
        &messages,
        &dismissed_ids,
        running,
        current_run_id.as_deref(),
        has_more,
    );
    EnTlVmPlacedReceiptIds {
        by_message: out.by_message.into_iter().collect(),
        after_message: out.after_message.into_iter().collect(),
        live: out.live,
        trailing: out.trailing,
    }
}

#[uniffi::export]
pub fn en_tl_vm_cache_state_label(raw: Option<String>) -> Option<String> {
    cache_state_label(raw.as_deref()).map(str::to_string)
}

#[uniffi::export]
pub fn en_tl_vm_receipt_verb(kind: String, state: String) -> String {
    receipt_verb(&kind, &state)
}

#[uniffi::export]
pub fn en_tl_vm_receipt_subject(kind: String, capability: String, packages: Vec<String>) -> String {
    receipt_subject(&kind, &capability, &packages)
}

#[uniffi::export]
pub fn en_tl_vm_receipt_cache_summary(
    kind: String,
    state: String,
    cache_hits: Option<i64>,
    cache_misses: Option<i64>,
    package_cache_states: Vec<Option<String>>,
) -> Option<String> {
    receipt_cache_summary(
        &kind,
        &state,
        cache_hits,
        cache_misses,
        &package_cache_states,
    )
    .map(str::to_string)
}

#[allow(clippy::too_many_arguments)]
#[uniffi::export]
pub fn en_tl_vm_receipt_meta_summary(
    kind: String,
    state: String,
    decision_scope: String,
    duration_ms: Option<i64>,
    cache_hits: Option<i64>,
    cache_misses: Option<i64>,
    package_cache_states: Vec<Option<String>>,
) -> String {
    receipt_meta_summary(
        &kind,
        &state,
        &decision_scope,
        duration_ms,
        cache_hits,
        cache_misses,
        &package_cache_states,
    )
}

#[uniffi::export]
pub fn en_tl_vm_header_pill_label(
    package_count: i64,
    capability_values: Vec<String>,
    pending_count: i64,
) -> Option<String> {
    header_pill_label(
        package_count.max(0) as usize,
        &capability_values,
        pending_count.max(0) as usize,
    )
}

// MARK: - Wire DTOs & Dispatch

#[derive(Deserialize)]
struct IntReq {
    value: i64,
}

#[derive(Deserialize)]
struct OptIntReq {
    #[serde(default)]
    value: Option<i64>,
}

#[derive(Deserialize)]
struct StringReq {
    value: String,
}

#[derive(Deserialize)]
struct OptStringReq {
    #[serde(default)]
    value: Option<String>,
}

#[derive(Serialize)]
struct StringResp {
    value: String,
}

#[derive(Serialize)]
struct OptStringResp {
    value: Option<String>,
}

#[derive(Deserialize)]
struct HitRateReq {
    hits: i64,
    misses: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CapabilityInfoResp {
    label: String,
    short_badge: String,
    icon: String,
    description: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PinStatusReq {
    auto_update: bool,
    refresh_interval_days: i64,
    #[serde(default)]
    pinned_at: Option<String>,
    now_epoch_ms: i64,
}

#[derive(Deserialize)]
struct JobTitleReq {
    op: String,
    target: String,
}

#[derive(Serialize)]
struct IdsResp {
    ids: Vec<String>,
}

#[derive(Deserialize)]
struct EncodeIdsReq {
    ids: Vec<String>,
    limit: i64,
}

#[derive(Deserialize)]
struct AddIdReq {
    id: String,
    existing: Vec<String>,
    limit: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlaceSettledReq {
    requests: Vec<SettledRequestInput>,
    messages: Vec<AnchorMessageInput>,
    dismissed_ids: Vec<String>,
    running: bool,
    #[serde(default)]
    current_run_id: Option<String>,
    has_more: bool,
}

#[derive(Deserialize)]
struct ReceiptVerbReq {
    kind: String,
    state: String,
}

#[derive(Deserialize)]
struct ReceiptSubjectReq {
    kind: String,
    capability: String,
    packages: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReceiptCacheReq {
    kind: String,
    state: String,
    #[serde(default)]
    cache_hits: Option<i64>,
    #[serde(default)]
    cache_misses: Option<i64>,
    #[serde(default)]
    package_cache_states: Vec<Option<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReceiptMetaReq {
    kind: String,
    state: String,
    decision_scope: String,
    #[serde(default)]
    duration_ms: Option<i64>,
    #[serde(default)]
    cache_hits: Option<i64>,
    #[serde(default)]
    cache_misses: Option<i64>,
    #[serde(default)]
    package_cache_states: Vec<Option<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HeaderPillReq {
    package_count: usize,
    capability_values: Vec<String>,
    pending_count: usize,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "vm_deps.format_bytes" => {
            let req: IntReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: format_bytes(req.value),
            })
            .map_err(|e| e.to_string())
        }
        "vm_deps.format_hit_rate" => {
            let req: HitRateReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: format_hit_rate(req.hits, req.misses),
            })
            .map_err(|e| e.to_string())
        }
        "vm_deps.bucket_label" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: bucket_label(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "vm_deps.capability_info" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let (label, short_badge, icon, description) = capability_info(&req.value);
            serde_json::to_string(&CapabilityInfoResp {
                label,
                short_badge,
                icon: icon.to_string(),
                description: description.to_string(),
            })
            .map_err(|e| e.to_string())
        }
        "vm_deps.normalize_nix_attr" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: normalize_nix_attr(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "vm_deps.short_flake_rev" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: short_flake_rev(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "vm_deps.cadence_label" => {
            let req: IntReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: cadence_label(req.value),
            })
            .map_err(|e| e.to_string())
        }
        "vm_deps.pin_status_summary" => {
            let req: PinStatusReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: pin_status_summary(
                    req.auto_update,
                    req.refresh_interval_days,
                    req.pinned_at.as_deref(),
                    req.now_epoch_ms,
                ),
            })
            .map_err(|e| e.to_string())
        }
        "vm_deps.job_display_title" => {
            let req: JobTitleReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: job_display_title(&req.op, &req.target),
            })
            .map_err(|e| e.to_string())
        }
        "vm_deps.scope_badge" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: scope_badge(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "vm_deps.format_duration" => {
            let req: OptIntReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: format_duration(req.value),
            })
            .map_err(|e| e.to_string())
        }
        "vm_deps.parse_dismissed_receipt_ids" => {
            let req: OptStringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&IdsResp {
                ids: parse_dismissed_receipt_ids(req.value.as_deref()),
            })
            .map_err(|e| e.to_string())
        }
        "vm_deps.encode_dismissed_receipt_ids" => {
            let req: EncodeIdsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: encode_dismissed_receipt_ids(&req.ids, req.limit),
            })
            .map_err(|e| e.to_string())
        }
        "vm_deps.adding_dismissed_receipt_id" => {
            let req: AddIdReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&IdsResp {
                ids: adding_dismissed_receipt_id(&req.id, &req.existing, req.limit),
            })
            .map_err(|e| e.to_string())
        }
        "vm_deps.place_settled_requests" => {
            let req: PlaceSettledReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let placed = place_settled_requests(
                &req.requests,
                &req.messages,
                &req.dismissed_ids,
                req.running,
                req.current_run_id.as_deref(),
                req.has_more,
            );
            serde_json::to_string(&placed).map_err(|e| e.to_string())
        }
        "vm_deps.cache_state_label" => {
            let req: OptStringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: cache_state_label(req.value.as_deref()).map(str::to_string),
            })
            .map_err(|e| e.to_string())
        }
        "vm_deps.receipt_verb" => {
            let req: ReceiptVerbReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: receipt_verb(&req.kind, &req.state),
            })
            .map_err(|e| e.to_string())
        }
        "vm_deps.receipt_subject" => {
            let req: ReceiptSubjectReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: receipt_subject(&req.kind, &req.capability, &req.packages),
            })
            .map_err(|e| e.to_string())
        }
        "vm_deps.receipt_cache_summary" => {
            let req: ReceiptCacheReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: receipt_cache_summary(
                    &req.kind,
                    &req.state,
                    req.cache_hits,
                    req.cache_misses,
                    &req.package_cache_states,
                )
                .map(str::to_string),
            })
            .map_err(|e| e.to_string())
        }
        "vm_deps.receipt_meta_summary" => {
            let req: ReceiptMetaReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: receipt_meta_summary(
                    &req.kind,
                    &req.state,
                    &req.decision_scope,
                    req.duration_ms,
                    req.cache_hits,
                    req.cache_misses,
                    &req.package_cache_states,
                ),
            })
            .map_err(|e| e.to_string())
        }
        "vm_deps.header_pill_label" => {
            let req: HeaderPillReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: header_pill_label(
                    req.package_count,
                    &req.capability_values,
                    req.pending_count,
                ),
            })
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown vm_deps op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_hit_rate_and_nix_attr() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1_536), "1.5 KB");
        assert_eq!(format_bytes(420 * 1024 * 1024), "420 MB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.0 GB");
        assert_eq!(format_hit_rate(0, 0), "\u{2014}");
        assert_eq!(format_hit_rate(94, 6), "94%");
        assert_eq!(
            normalize_nix_attr("nixpkgs#rustc").as_deref(),
            Some("rustc")
        );
        assert_eq!(normalize_nix_attr("../escape"), None);
        assert_eq!(normalize_nix_attr("-badflag"), None);
        assert_eq!(
            short_flake_rev("github:NixOS/nixpkgs/20075955deac2583bb12f07c51c2aeb157f4b2f0"),
            "20075955de"
        );
    }

    #[test]
    fn pin_summary_and_job_title() {
        let now_ms = parse_iso8601_to_unix_ms("2026-12-06T12:00:00Z").unwrap();
        assert_eq!(
            pin_status_summary(true, 14, Some("2026-12-03T12:00:00Z"), now_ms),
            "Auto-updates bi-weekly · checked 3d ago"
        );
        assert_eq!(
            job_display_title("prewarm_package", "cargo,ffmpeg,jq,ripgrep,rustc"),
            "Pre-warm 5 toolbox pkgs (cargo, ffmpeg, jq, +2)"
        );
        assert_eq!(job_display_title("prune_cache", ""), "Prune all");
    }

    #[test]
    fn dismissed_ids_and_receipt_placement() {
        let mut d = Vec::new();
        d = adding_dismissed_receipt_id("r1", &d, 3);
        d = adding_dismissed_receipt_id("r2", &d, 3);
        d = adding_dismissed_receipt_id("r3", &d, 3);
        d = adding_dismissed_receipt_id("r1", &d, 3);
        assert_eq!(d, vec!["r2", "r3", "r1"]);
        d = adding_dismissed_receipt_id("r4", &d, 3);
        assert_eq!(d, vec!["r3", "r1", "r4"]);
        let enc = encode_dismissed_receipt_ids(&d, 3);
        assert_eq!(
            parse_dismissed_receipt_ids(Some(&enc)),
            vec!["r3", "r1", "r4"]
        );

        let msgs = vec![
            AnchorMessageInput {
                id: "u1".into(),
                is_user: true,
                is_assistant: false,
                created_at: "2026-12-06T13:30:00Z".into(),
                run_id: None,
                turn_seq: None,
            },
            AnchorMessageInput {
                id: "a1-open".into(),
                is_user: false,
                is_assistant: true,
                created_at: "2026-12-06T13:30:20Z".into(),
                run_id: Some("run-1".into()),
                turn_seq: Some(1),
            },
            AnchorMessageInput {
                id: "a1-final".into(),
                is_user: false,
                is_assistant: true,
                created_at: "2026-12-06T13:30:30Z".into(),
                run_id: Some("run-1".into()),
                turn_seq: Some(1),
            },
        ];
        let reqs = vec![
            SettledRequestInput {
                id: "r-t1".into(),
                state: "installed".into(),
                created_at: "2026-12-06T13:30:05Z".into(),
                completed_at: None,
                run_id: Some("run-1".into()),
            },
            SettledRequestInput {
                id: "r-live".into(),
                state: "installed".into(),
                created_at: "2026-12-06T13:33:00Z".into(),
                completed_at: None,
                run_id: Some("run-1".into()),
            },
        ];
        let placed = place_settled_requests(&reqs, &msgs, &[], true, Some("run-1"), true);
        assert_eq!(
            placed.by_message.get("a1-final"),
            Some(&vec!["r-t1".to_string()])
        );
        assert_eq!(placed.live, vec!["r-live".to_string()]);
    }

    #[test]
    fn space_scope_and_space_packages_receipt() {
        assert_eq!(scope_badge("space"), "Space toolchain");
        assert_eq!(receipt_verb("space_packages", "installed"), "Saved");
        assert_eq!(receipt_verb("space_packages", "denied"), "Declined");
        assert_eq!(receipt_subject("space_packages", "", &[]), "space packages");
        assert_eq!(
            receipt_subject("space_packages", "", &["cargo".into(), "rustc".into()]),
            "cargo, rustc"
        );
        assert_eq!(
            receipt_meta_summary(
                "space_packages",
                "installed",
                "space",
                None,
                None,
                None,
                &[]
            ),
            "Space toolchain"
        );
    }
}
