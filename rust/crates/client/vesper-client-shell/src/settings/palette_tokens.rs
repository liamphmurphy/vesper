//! Palette tokens, theme presets, WCAG contrast helpers, and appearance preferences
//! (`PaletteTokens.swift`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

use serde::Serialize;
use serde_json::Value;

/// Custom palette overrides for a base preset.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetCustomPaletteOverrides {
    pub base: String,
    pub dark: HashMap<String, String>,
    pub light: HashMap<String, String>,
}

impl Default for ShSetCustomPaletteOverrides {
    fn default() -> Self {
        Self {
            base: "evening-star".to_string(),
            dark: HashMap::new(),
            light: HashMap::new(),
        }
    }
}

/// Persisted appearance settings mirrored across native and web shells.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShSetAppearancePreference {
    pub mode: String,
    pub palette: String,
    pub text_size: String,
    pub content_text_scale: f64,
    pub chat_avatar_size: String,
    pub custom: ShSetCustomPaletteOverrides,
}

impl Default for ShSetAppearancePreference {
    fn default() -> Self {
        Self {
            mode: "system".to_string(),
            palette: "evening-star".to_string(),
            text_size: "default".to_string(),
            content_text_scale: 1.0,
            chat_avatar_size: "medium".to_string(),
            custom: ShSetCustomPaletteOverrides::default(),
        }
    }
}

/// A named palette preset with derived dark and light token maps.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetPalettePreset {
    pub id: String,
    pub name: String,
    pub description: String,
    pub source: Option<String>,
    pub dark: HashMap<String, String>,
    pub light: HashMap<String, String>,
}

/// A labeled editor group of palette token keys.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetEditorGroup {
    pub label: String,
    pub keys: Vec<String>,
}

/// A WCAG contrast warning for a foreground/background token pair.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShSetContrastWarning {
    pub name: String,
    pub ratio: f64,
}

/// Result of importing a `vesper-palette.json` payload.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum ShSetPaletteImportResult {
    Ok {
        preference: ShSetAppearancePreference,
    },
    TooLarge,
    InvalidFormat,
}

/// Chat avatar layout metrics for a given `AppearanceChatAvatarSize`.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShSetChatAvatarMetrics {
    pub points: f64,
    pub gutter_spacing: f64,
    pub body_leading_inset: f64,
}

const TEXT_SIZE_ORDER: [&str; 8] = [
    "xsmall", "small", "default", "large", "larger", "xlarge", "xxlarge", "xxxlarge",
];

const CONTENT_SCALE_MIN: f64 = 0.80;
const CONTENT_SCALE_MAX: f64 = 1.75;
const PALETTE_IMPORT_MAX_BYTES: usize = 40_000;

/// Returns layout metrics for `AppearanceChatAvatarSize` (`small`, `medium`, `large`).
#[uniffi::export]
pub fn sh_set_chat_avatar_metrics(size: String) -> ShSetChatAvatarMetrics {
    let (points, gutter_spacing) = match size.as_str() {
        "small" => (24.0, 8.0),
        "large" => (48.0, 12.0),
        _ => (36.0, 10.0),
    };
    ShSetChatAvatarMetrics {
        points,
        gutter_spacing,
        body_leading_inset: points + gutter_spacing,
    }
}

/// Clamps `.large` chat avatars to `.medium` when docked.
#[uniffi::export]
pub fn sh_set_chat_avatar_resolved(size: String, docked: bool) -> String {
    if docked && size == "large" {
        "medium".to_string()
    } else {
        size
    }
}

/// Returns the type scale factor for an `AppearanceTextSize` raw value.
#[uniffi::export]
pub fn sh_set_text_size_scale(size: String) -> f64 {
    match size.as_str() {
        "xsmall" => 0.80,
        "small" => 0.92,
        "default" => 1.0,
        "large" => 1.12,
        "larger" => 1.25,
        "xlarge" => 1.40,
        "xxlarge" => 1.55,
        "xxxlarge" => 1.75,
        _ => 1.0,
    }
}

/// Returns the next larger `AppearanceTextSize` raw value, clamped at `"xxxlarge"`.
#[uniffi::export]
pub fn sh_set_text_size_step_in(size: String) -> String {
    if let Some(idx) = TEXT_SIZE_ORDER.iter().position(|&s| s == size)
        && idx + 1 < TEXT_SIZE_ORDER.len()
    {
        return TEXT_SIZE_ORDER[idx + 1].to_string();
    }
    size
}

/// Returns the next smaller `AppearanceTextSize` raw value, clamped at `"xsmall"`.
#[uniffi::export]
pub fn sh_set_text_size_step_out(size: String) -> String {
    if let Some(idx) = TEXT_SIZE_ORDER.iter().position(|&s| s == size)
        && idx > 0
    {
        return TEXT_SIZE_ORDER[idx - 1].to_string();
    }
    size
}

/// Clamps content text scale to `0.80..=1.75` rounded to 2 decimal places; non-finite defaults to `1.0`.
#[uniffi::export]
pub fn sh_set_clamp_content_text_scale(value: f64) -> f64 {
    if !value.is_finite() {
        return 1.0;
    }
    let clamped = value.clamp(CONTENT_SCALE_MIN, CONTENT_SCALE_MAX);
    (clamped * 100.0).round() / 100.0
}

/// Returns the percentage label for a content text scale (e.g. `"125%"`).
#[uniffi::export]
pub fn sh_set_content_text_percent_label(value: f64) -> String {
    let clamped = sh_set_clamp_content_text_scale(value);
    format!("{}%", (clamped * 100.0).round() as i64)
}

#[derive(Serialize)]
struct SortedCustomOverrides<'a> {
    base: &'a str,
    dark: BTreeMap<&'a str, &'a str>,
    light: BTreeMap<&'a str, &'a str>,
}

impl<'a> From<&'a ShSetCustomPaletteOverrides> for SortedCustomOverrides<'a> {
    fn from(c: &'a ShSetCustomPaletteOverrides) -> Self {
        Self {
            base: &c.base,
            dark: c
                .dark
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect(),
            light: c
                .light
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect(),
        }
    }
}

/// Serializes the pretty-printed exportable `vesper-palette.json` payload.
#[uniffi::export]
pub fn sh_set_export_palette_json(pref: ShSetAppearancePreference) -> String {
    #[derive(Serialize)]
    struct Payload<'a> {
        custom: SortedCustomOverrides<'a>,
        palette: &'a str,
        version: i32,
    }
    let payload = Payload {
        custom: SortedCustomOverrides::from(&pref.custom),
        palette: &pref.palette,
        version: 1,
    };
    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string())
}

/// Validates and parses an imported `vesper-palette.json` payload (40 KB cap),
/// preserving `mode`, `text_size`, `content_text_scale`, and `chat_avatar_size` from `preserving`.
#[uniffi::export]
pub fn sh_set_import_palette_json(
    raw_bytes: Vec<u8>,
    preserving: ShSetAppearancePreference,
) -> ShSetPaletteImportResult {
    if raw_bytes.len() > PALETTE_IMPORT_MAX_BYTES {
        return ShSetPaletteImportResult::TooLarge;
    }
    let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(&raw_bytes) else {
        return ShSetPaletteImportResult::InvalidFormat;
    };
    let version_ok = match obj.get("version") {
        Some(Value::Number(n)) => n.as_i64() == Some(1) || n.as_f64() == Some(1.0),
        _ => false,
    };
    let Some(raw_palette) = obj.get("palette").and_then(Value::as_str) else {
        return ShSetPaletteImportResult::InvalidFormat;
    };
    if !version_ok || (raw_palette != "custom" && preset_by_id(raw_palette).is_none()) {
        return ShSetPaletteImportResult::InvalidFormat;
    }
    let mut next = preserving;
    next.palette = raw_palette.to_string();
    next.custom =
        normalize_custom_value(obj.get("custom"), &ShSetCustomPaletteOverrides::default());
    ShSetPaletteImportResult::Ok { preference: next }
}

/// Normalizes a partial/untrusted JSON object for `AppearancePreference`.
#[uniffi::export]
pub fn sh_set_normalize_appearance_json(
    raw_json: String,
    base: ShSetAppearancePreference,
) -> ShSetAppearancePreference {
    let Ok(val) = serde_json::from_str::<Value>(&raw_json) else {
        return base;
    };
    normalize_appearance_value(&val, &base)
}

pub(crate) fn normalize_appearance_value(
    raw: &Value,
    base: &ShSetAppearancePreference,
) -> ShSetAppearancePreference {
    let Some(src) = raw.as_object() else {
        return base.clone();
    };
    let mut out = base.clone();
    if let Some(m) = src.get("mode").and_then(Value::as_str)
        && matches!(m, "system" | "dark" | "light")
    {
        out.mode = m.to_string();
    }
    if let Some(p) = src.get("palette").and_then(Value::as_str)
        && (p == "custom" || preset_by_id(p).is_some())
    {
        out.palette = p.to_string();
    }
    if let Some(ts) = src.get("textSize").and_then(Value::as_str)
        && TEXT_SIZE_ORDER.contains(&ts)
    {
        out.text_size = ts.to_string();
    }
    if let Some(cs) = src.get("contentTextScale").and_then(Value::as_f64) {
        out.content_text_scale = sh_set_clamp_content_text_scale(cs);
    }
    if let Some(av) = src.get("chatAvatarSize").and_then(Value::as_str)
        && matches!(av, "small" | "medium" | "large")
    {
        out.chat_avatar_size = av.to_string();
    }
    if let Some(custom_val) = src.get("custom")
        && !custom_val.is_null()
    {
        out.custom = normalize_custom_value(Some(custom_val), &base.custom);
    }
    out
}

fn normalize_custom_value(
    raw: Option<&Value>,
    fallback: &ShSetCustomPaletteOverrides,
) -> ShSetCustomPaletteOverrides {
    let Some(src) = raw.and_then(Value::as_object) else {
        return fallback.clone();
    };
    let mut out = fallback.clone();
    if let Some(b) = src.get("base").and_then(Value::as_str)
        && preset_by_id(b).is_some()
    {
        out.base = b.to_string();
    }
    if let Some(dark) = src.get("dark")
        && dark.is_object()
    {
        out.dark = clean_overrides_value(dark);
    }
    if let Some(light) = src.get("light")
        && light.is_object()
    {
        out.light = clean_overrides_value(light);
    }
    out
}

fn clean_overrides_value(val: &Value) -> HashMap<String, String> {
    let Some(map) = val.as_object() else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    for key in color_keys_slice() {
        if let Some(s) = map.get(key.as_str()).and_then(Value::as_str)
            && is_opaque_hex_str(s)
        {
            out.insert(key.clone(), s.to_ascii_lowercase());
        }
    }
    out
}

const DUSK_DARK_RAW: &[(&str, &str)] = &[
    ("shadow-float", "0 16px 40px rgba(0, 0, 0, 0.5)"),
    ("brand-deep", "#2B2366"),
    ("brand-violet", "#C79DFF"),
    ("brand-star", "#F2A97E"),
    ("bg", "#14141C"),
    ("bg-sidebar", "#101017"),
    ("bg-panel", "#191921"),
    ("surface", "#1C1C27"),
    ("surface-raised", "#292937"),
    ("surface-sunken", "#12121A"),
    ("hover", "#2C2C38"),
    ("selected", "#302B4B"),
    ("border", "#343441"),
    ("border-subtle", "#30303D"),
    ("border-row", "#181722"),
    ("border-strong", "#2E2B3B"),
    ("track", "#262432"),
    ("text", "#F0EFF7"),
    ("text-2", "#CBC9D6"),
    ("text-secondary", "#B3B2C5"),
    ("text-tertiary", "#9998AF"),
    ("text-on-accent", "#120F24"),
    ("accent", "#B3A5FF"),
    ("accent-soft", "#B3A5FF26"),
    ("state-backlog", "#6B6B73"),
    ("state-todo", "#A1A1AA"),
    ("state-progress", "#F0BF4C"),
    ("state-review", "#4EA7FC"),
    ("state-done", "#6DDAC1"),
    ("state-human", "#FFC28B"),
    ("state-blocked", "#FF938E"),
    ("priority-urgent", "#F2994A"),
    ("pill-human-bg", "#F59E5B1F"),
    ("pill-human-fg", "#F7B07A"),
    ("pill-blocked-bg", "#EF64611F"),
    ("pill-blocked-fg", "#F48A87"),
    ("pill-review-bg", "#4EA7FC1F"),
    ("pill-review-fg", "#7CBEFD"),
    ("pill-done-bg", "#4CB7821F"),
    ("pill-done-fg", "#6FCF97"),
    ("pill-neutral-bg", "#24222F"),
    ("pill-neutral-fg", "#A4A1B3"),
    ("agent-atlas", "#A3A6FF"),
    ("agent-atlas-bg", "#8B8FFF26"),
    ("agent-quill", "#3FC1B0"),
    ("agent-quill-bg", "#3FC1B024"),
    ("agent-sentry", "#F48A98"),
    ("agent-sentry-bg", "#F27A8A24"),
    ("agent-juno", "#5EA8FF"),
    ("agent-juno-bg", "#5EA8FF24"),
    ("agent-nova", "#F0BF4C"),
    ("agent-nova-bg", "#F0BF4C24"),
    ("agent-relay", "#6FCF7F"),
    ("agent-relay-bg", "#6FCF7F24"),
    ("agent-pike", "#E8925A"),
    ("agent-pike-bg", "#E8925A24"),
    ("agent-echo", "#B98BF5"),
    ("agent-echo-bg", "#B98BF524"),
    ("human-avatar-bg", "#2A2836"),
    ("persona-ink", "100%"),
    ("persona-tint", "15%"),
    ("doc-prd", "#A3A6FF"),
    ("doc-prd-bg", "#8B8FFF1F"),
    ("doc-spec", "#7CBEFD"),
    ("doc-spec-bg", "#4EA7FC1F"),
    ("doc-adr", "#F0BF4C"),
    ("doc-adr-bg", "#F0BF4C1F"),
    ("doc-report", "#6FCF7F"),
    ("doc-report-bg", "#6FCF7F1F"),
    ("doc-design", "#F48A98"),
    ("doc-design-bg", "#F27A8A1F"),
    ("doc-mockup", "#5FD0C8"),
    ("doc-mockup-bg", "#3FC8BE1F"),
    ("doc-note", "#B9B9C3"),
    ("doc-note-bg", "#B9B9C31A"),
    ("row-hover", "#15141E"),
    ("border-hover", "#332F42"),
    ("border-float", "#2E2B3B"),
    ("kbd-border", "#2E2B3B"),
    ("btn-secondary-bg", "#201E2C"),
    ("btn-secondary-border", "#3A3650"),
    ("btn-outline-bg", "#15141F"),
    ("approve-fg", "#1A1206"),
    ("segment-on", "#24222F"),
    ("command-on", "#24222F"),
    ("search-bg", "#15141F"),
    ("priority-unlit", "#363345"),
    ("unassigned", "#48455A"),
    ("scrim", "rgba(6, 5, 12, 0.62)"),
    ("viz-surface", "#15141F"),
    ("viz-panel", "#1F1D2C"),
    ("viz-ink", "#EEEDF3"),
    ("viz-muted", "#A4A1B3"),
    ("viz-line", "#4A4658"),
    ("viz-grid", "#26242F"),
    ("viz-1", "#B3A5FF"),
    ("viz-2", "#6DDAC1"),
    ("viz-3", "#FFC28B"),
    ("viz-4", "#C79DFF"),
    ("viz-5", "#FF938E"),
    ("viz-6", "#008300"),
    ("viz-7", "#F49ABA"),
    ("viz-8", "#E66767"),
];

const DUSK_LIGHT_RAW: &[(&str, &str)] = &[
    ("brand-deep", "#2B2366"),
    ("brand-violet", "#7044B8"),
    ("brand-star", "#F2A97E"),
    ("bg", "#FBFAFF"),
    ("bg-sidebar", "#F0EFF7"),
    ("bg-panel", "#F5F4FA"),
    ("surface", "#FFFFFF"),
    ("surface-raised", "#F0EFF8"),
    ("surface-sunken", "#F6F5FA"),
    ("hover", "#EAE9F3"),
    ("selected", "#E8E3FF"),
    ("border", "#DEDDE9"),
    ("border-subtle", "#E6E5EE"),
    ("border-row", "#F1EFF6"),
    ("border-strong", "#DEDAEA"),
    ("track", "#ECE9F3"),
    ("text", "#212035"),
    ("text-2", "#3A3747"),
    ("text-secondary", "#605E76"),
    ("text-tertiary", "#67667D"),
    ("text-on-accent", "#FFFFFF"),
    ("accent", "#6041C6"),
    ("accent-soft", "#6041C61F"),
    ("state-backlog", "#A8A8B0"),
    ("state-todo", "#8A8A93"),
    ("state-progress", "#D49A0A"),
    ("state-review", "#2F7FE0"),
    ("state-done", "#007962"),
    ("state-human", "#995011"),
    ("state-blocked", "#B63042"),
    ("priority-urgent", "#EB7A1E"),
    ("pill-human-bg", "#F59E5B26"),
    ("pill-human-fg", "#9A4A0E"),
    ("pill-blocked-bg", "#D9424B1A"),
    ("pill-blocked-fg", "#A82A33"),
    ("pill-review-bg", "#2F7FE01A"),
    ("pill-review-fg", "#1D5FB0"),
    ("pill-done-bg", "#2E9E681A"),
    ("pill-done-fg", "#1E7048"),
    ("pill-neutral-bg", "#F0EEF6"),
    ("pill-neutral-fg", "#55526A"),
    ("agent-atlas", "#4547C9"),
    ("agent-atlas-bg", "#5558E31F"),
    ("agent-quill", "#0B7A6E"),
    ("agent-quill-bg", "#0F8A7C1A"),
    ("agent-sentry", "#B42F48"),
    ("agent-sentry-bg", "#C2364F17"),
    ("agent-juno", "#1D5FB0"),
    ("agent-juno-bg", "#2F7FE01A"),
    ("agent-nova", "#8A6100"),
    ("agent-nova-bg", "#D49A0A1F"),
    ("agent-relay", "#277538"),
    ("agent-relay-bg", "#2E85401A"),
    ("agent-pike", "#A44A18"),
    ("agent-pike-bg", "#B5541F17"),
    ("agent-echo", "#6C3BB8"),
    ("agent-echo-bg", "#7A45C917"),
    ("human-avatar-bg", "#E5E1EE"),
    ("persona-ink", "50%"),
    ("persona-tint", "20%"),
    ("doc-prd", "#4547C9"),
    ("doc-prd-bg", "#5558E31A"),
    ("doc-spec", "#1D5FB0"),
    ("doc-spec-bg", "#2F7FE01A"),
    ("doc-adr", "#8A6100"),
    ("doc-adr-bg", "#D49A0A1F"),
    ("doc-report", "#1E7048"),
    ("doc-report-bg", "#2E9E681A"),
    ("doc-design", "#B42F48"),
    ("doc-design-bg", "#C2364F17"),
    ("doc-mockup", "#0E7C75"),
    ("doc-mockup-bg", "#14A8A01A"),
    ("doc-note", "#55555F"),
    ("doc-note-bg", "#6B6B751A"),
    ("row-hover", "#F7F5FB"),
    ("border-hover", "#D3CEE2"),
    ("border-float", "#DEDAEA"),
    ("kbd-border", "#DEDAEA"),
    ("btn-secondary-bg", "#FFFFFF"),
    ("btn-secondary-border", "#D3CEE2"),
    ("btn-outline-bg", "#FFFFFF"),
    ("approve-fg", "#1A1206"),
    ("segment-on", "#ECE8F7"),
    ("command-on", "#ECE8F7"),
    ("search-bg", "#FFFFFF"),
    ("priority-unlit", "#D4D4DA"),
    ("unassigned", "#B8B8C0"),
    ("scrim", "rgba(23, 23, 26, 0.32)"),
    (
        "shadow-float",
        "0 12px 32px rgba(23, 23, 26, 0.12), 0 0 0 1px rgba(23, 23, 26, 0.04)",
    ),
    ("viz-surface", "#FFFFFF"),
    ("viz-panel", "#F3F1F8"),
    ("viz-ink", "#17151F"),
    ("viz-muted", "#55526A"),
    ("viz-line", "#B9B6C6"),
    ("viz-grid", "#ECE9F3"),
    ("viz-1", "#6041C6"),
    ("viz-2", "#007962"),
    ("viz-3", "#995011"),
    ("viz-4", "#7044B8"),
    ("viz-5", "#B63042"),
    ("viz-6", "#008300"),
    ("viz-7", "#AF3B6A"),
    ("viz-8", "#E34948"),
];

fn dusk_dark_map() -> HashMap<String, String> {
    DUSK_DARK_RAW
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

fn dusk_light_map() -> HashMap<String, String> {
    DUSK_LIGHT_RAW
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

fn color_keys_slice() -> &'static Vec<String> {
    static KEYS: OnceLock<Vec<String>> = OnceLock::new();
    KEYS.get_or_init(|| {
        DUSK_DARK_RAW
            .iter()
            .filter(|(_, v)| is_hex_str(v))
            .map(|(k, _)| (*k).to_string())
            .collect()
    })
}

/// Editor groups for the palette customizer UI.
#[uniffi::export]
pub fn sh_set_palette_editor_groups() -> Vec<ShSetEditorGroup> {
    let mut viz: Vec<String> = vec![
        "viz-surface",
        "viz-panel",
        "viz-ink",
        "viz-muted",
        "viz-line",
        "viz-grid",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    for i in 1..=8 {
        viz.push(format!("viz-{i}"));
    }
    vec![
        ShSetEditorGroup {
            label: "Backgrounds and surfaces".to_string(),
            keys: vec![
                "bg",
                "bg-sidebar",
                "bg-panel",
                "surface",
                "surface-raised",
                "surface-sunken",
                "border",
                "border-strong",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        },
        ShSetEditorGroup {
            label: "Text and buttons".to_string(),
            keys: vec![
                "text",
                "text-2",
                "text-secondary",
                "text-tertiary",
                "accent",
                "text-on-accent",
                "btn-secondary-bg",
                "btn-secondary-border",
                "btn-outline-bg",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        },
        ShSetEditorGroup {
            label: "Status colors".to_string(),
            keys: vec![
                "state-backlog",
                "state-todo",
                "state-progress",
                "state-review",
                "state-done",
                "state-human",
                "state-blocked",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        },
        ShSetEditorGroup {
            label: "Charts and SVGs".to_string(),
            keys: viz,
        },
    ]
}

/// Color keys not included in the basic editor groups.
#[uniffi::export]
pub fn sh_set_palette_advanced_color_keys() -> Vec<String> {
    let basic: HashSet<String> = sh_set_palette_editor_groups()
        .into_iter()
        .flat_map(|g| g.keys)
        .collect();
    color_keys_slice()
        .iter()
        .filter(|k| !basic.contains(*k))
        .cloned()
        .collect()
}

/// Formats a token key into a human-readable title.
#[uniffi::export]
pub fn sh_set_palette_token_title(key: String) -> String {
    if key == "bg" {
        return "Background".to_string();
    }
    let s = if let Some(rest) = key.strip_prefix("viz-") {
        format!("Diagram {rest}")
    } else {
        key
    };
    let s = s.replace('-', " ");
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => s,
    }
}

fn is_hex_str(value: &str) -> bool {
    let Some(rest) = value.strip_prefix('#') else {
        return false;
    };
    (rest.len() == 6 || rest.len() == 8) && rest.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_opaque_hex_str(value: &str) -> bool {
    let Some(rest) = value.strip_prefix('#') else {
        return false;
    };
    rest.len() == 6 && rest.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Returns true if `value` is opaque `#RRGGBB`.
#[uniffi::export]
pub fn sh_set_palette_is_opaque_hex(value: String) -> bool {
    is_opaque_hex_str(&value)
}

fn parse_rgb(hex: &str) -> (i32, i32, i32) {
    let Some(rest) = hex.strip_prefix('#') else {
        return (0, 0, 0);
    };
    if rest.len() < 6 || !rest.is_ascii() {
        return (0, 0, 0);
    }
    let r = i32::from_str_radix(&rest[0..2], 16).unwrap_or(0);
    let g = i32::from_str_radix(&rest[2..4], 16).unwrap_or(0);
    let b = i32::from_str_radix(&rest[4..6], 16).unwrap_or(0);
    (r, g, b)
}

fn mix_str(a: &str, b: &str, weight: f64) -> String {
    let (ar, ag, ab) = parse_rgb(a);
    let (br, bg, bb) = parse_rgb(b);
    let ch = |x: i32, y: i32| -> u8 {
        ((x as f64) * (1.0 - weight) + (y as f64) * weight + 0.5)
            .floor()
            .clamp(0.0, 255.0) as u8
    };
    format!("#{:02x}{:02x}{:02x}", ch(ar, br), ch(ag, bg), ch(ab, bb))
}

/// Linearly mixes two `#RRGGBB` colors with `weight` toward `b`.
#[uniffi::export]
pub fn sh_set_palette_mix(a: String, b: String, weight: f64) -> String {
    mix_str(&a, &b, weight)
}

fn luminance_str(hex: &str) -> f64 {
    let (r, g, b) = parse_rgb(hex);
    let comp = |c: i32| -> f64 {
        let n = (c as f64) / 255.0;
        if n <= 0.04045 {
            n / 12.92
        } else {
            ((n + 0.055) / 1.055).powf(2.4)
        }
    };
    comp(r) * 0.2126 + comp(g) * 0.7152 + comp(b) * 0.0722
}

/// Computes relative WCAG luminance for a `#RRGGBB` color.
#[uniffi::export]
pub fn sh_set_palette_luminance(hex: String) -> f64 {
    luminance_str(&hex)
}

fn contrast_str(a: &str, b: &str) -> f64 {
    let x = luminance_str(a);
    let y = luminance_str(b);
    let (hi, lo) = if x >= y { (x, y) } else { (y, x) };
    (hi + 0.05) / (lo + 0.05)
}

/// Computes WCAG contrast ratio between two `#RRGGBB` colors.
#[uniffi::export]
pub fn sh_set_palette_contrast(a: String, b: String) -> f64 {
    contrast_str(&a, &b)
}

fn readable_str(color: &str, backgrounds: &[&str], minimum: f64) -> String {
    let Some(&first_bg) = backgrounds.first() else {
        return color.to_string();
    };
    let target = if contrast_str("#ffffff", first_bg) > contrast_str("#000000", first_bg) {
        "#ffffff"
    } else {
        "#000000"
    };
    for i in 0..=100 {
        let candidate = mix_str(color, target, (i as f64) / 100.0);
        if backgrounds
            .iter()
            .all(|bg| contrast_str(&candidate, bg) >= minimum)
        {
            return candidate;
        }
    }
    target.to_string()
}

/// Nudges `color` toward white or black until it meets `minimum` WCAG contrast against all `backgrounds`.
#[uniffi::export(default(minimum = 4.5))]
pub fn sh_set_palette_readable(color: String, backgrounds: Vec<String>, minimum: f64) -> String {
    let bg_refs: Vec<&str> = backgrounds.iter().map(String::as_str).collect();
    readable_str(&color, &bg_refs, minimum)
}

struct Seed<'a> {
    bg: &'a str,
    surface: &'a str,
    text: &'a str,
    accent: &'a str,
    series: [&'a str; 8],
}

fn derive_tokens(seed: &Seed<'_>, dark: bool) -> HashMap<String, String> {
    let mut t = if dark {
        dusk_dark_map()
    } else {
        dusk_light_map()
    };
    let raised = mix_str(seed.surface, seed.text, if dark { 0.035 } else { 0.0 });
    let grounds = [seed.bg, seed.surface, raised.as_str()];
    let s = seed.series;

    t.insert("bg".into(), seed.bg.into());
    t.insert("bg-sidebar".into(), mix_str(seed.bg, seed.surface, 0.6));
    t.insert("bg-panel".into(), mix_str(seed.bg, seed.surface, 0.35));
    t.insert("surface".into(), seed.surface.into());
    t.insert("surface-raised".into(), raised.clone());
    t.insert("surface-sunken".into(), mix_str(seed.bg, seed.surface, 0.4));
    let hover = mix_str(seed.surface, seed.text, 0.065);
    t.insert("hover".into(), hover.clone());
    let selected = mix_str(seed.surface, seed.accent, 0.14);
    t.insert("selected".into(), selected.clone());
    let border = mix_str(seed.surface, seed.text, 0.13);
    t.insert("border".into(), border.clone());
    t.insert(
        "border-subtle".into(),
        mix_str(seed.surface, seed.text, 0.09),
    );
    t.insert("border-row".into(), mix_str(seed.surface, seed.text, 0.055));
    let border_strong = mix_str(seed.surface, seed.text, 0.22);
    t.insert("border-strong".into(), border_strong.clone());
    t.insert("track".into(), mix_str(seed.surface, seed.text, 0.14));

    let text = readable_str(seed.text, &grounds, 4.5);
    let text_2 = readable_str(&mix_str(seed.text, seed.bg, 0.12), &grounds, 4.5);
    let text_secondary = readable_str(&mix_str(seed.text, seed.bg, 0.28), &grounds, 4.5);
    let text_tertiary = readable_str(&mix_str(seed.text, seed.bg, 0.42), &grounds, 4.5);
    let accent = readable_str(seed.accent, &grounds, 3.0);

    t.insert("text".into(), text.clone());
    t.insert("text-2".into(), text_2);
    t.insert("text-secondary".into(), text_secondary.clone());
    t.insert("text-tertiary".into(), text_tertiary.clone());
    t.insert("accent".into(), accent.clone());
    t.insert("accent-soft".into(), format!("{}26", seed.accent));
    t.insert("brand-deep".into(), mix_str(seed.bg, s[6], 0.35));
    t.insert("brand-violet".into(), s[6].into());
    t.insert("brand-star".into(), s[1].into());
    t.insert(
        "human-avatar-bg".into(),
        mix_str(seed.surface, seed.text, 0.12),
    );
    t.insert(
        "text-on-accent".into(),
        readable_str(seed.bg, &[accent.as_str()], 4.5),
    );

    let states = [
        ("backlog", text_tertiary.as_str()),
        ("todo", text_secondary.as_str()),
        ("progress", s[3]),
        ("review", s[0]),
        ("done", s[2]),
        ("human", s[1]),
        ("blocked", s[7]),
    ];
    for (state, color) in states {
        t.insert(format!("state-{state}"), readable_str(color, &grounds, 4.5));
    }
    for state in ["human", "blocked", "review", "done", "neutral"] {
        let color = if state == "neutral" {
            text_secondary.clone()
        } else {
            t.get(&format!("state-{state}"))
                .cloned()
                .unwrap_or_default()
        };
        let pill_bg = mix_str(seed.surface, &color, 0.12);
        let pill_fg = readable_str(&color, &[pill_bg.as_str()], 4.5);
        t.insert(format!("pill-{state}-bg"), pill_bg);
        t.insert(format!("pill-{state}-fg"), pill_fg);
    }

    let agent_indices = [6, 5, 4, 0, 3, 2, 1, 7];
    let agent_names = [
        "atlas", "quill", "sentry", "juno", "nova", "relay", "pike", "echo",
    ];
    for (i, name) in agent_names.iter().enumerate() {
        let color = s[agent_indices[i]];
        let bg = mix_str(seed.surface, color, 0.14);
        let fg = readable_str(color, &[bg.as_str()], 4.5);
        t.insert(format!("agent-{name}-bg"), bg);
        t.insert(format!("agent-{name}"), fg);
    }

    let doc_indices = [6, 0, 3, 2, 4, 5, 6];
    let doc_names = ["prd", "spec", "adr", "report", "design", "mockup", "note"];
    for (i, name) in doc_names.iter().enumerate() {
        let color = s[doc_indices[i]];
        let bg = mix_str(seed.surface, color, 0.12);
        let fg = readable_str(color, &[bg.as_str()], 4.5);
        t.insert(format!("doc-{name}-bg"), bg);
        t.insert(format!("doc-{name}"), fg);
    }

    let state_human = t.get("state-human").cloned().unwrap_or_default();
    t.insert("priority-urgent".into(), state_human.clone());
    t.insert("row-hover".into(), hover);
    t.insert("border-hover".into(), border_strong.clone());
    t.insert("border-float".into(), border_strong.clone());
    t.insert("kbd-border".into(), border_strong.clone());
    t.insert("btn-secondary-bg".into(), seed.surface.into());
    t.insert("btn-secondary-border".into(), border_strong);
    t.insert("btn-outline-bg".into(), seed.surface.into());
    t.insert(
        "approve-fg".into(),
        readable_str(seed.bg, &[state_human.as_str()], 4.5),
    );
    t.insert("segment-on".into(), selected.clone());
    t.insert("command-on".into(), selected);
    t.insert("search-bg".into(), seed.surface.into());
    t.insert("priority-unlit".into(), border.clone());
    t.insert("unassigned".into(), text_tertiary);
    t.insert("scrim".into(), format!("{}b3", seed.bg));
    t.insert(
        "shadow-float".into(),
        format!("0 16px 40px {}{}", seed.bg, if dark { "cc" } else { "26" }),
    );
    t.insert("viz-surface".into(), seed.surface.into());
    t.insert("viz-panel".into(), raised.clone());
    t.insert("viz-ink".into(), text);
    t.insert("viz-muted".into(), text_secondary);
    t.insert("viz-line".into(), mix_str(seed.surface, seed.text, 0.4));
    t.insert("viz-grid".into(), border);

    let mut used = HashSet::new();
    for (i, &color) in s.iter().enumerate() {
        let mut resolved = readable_str(color, &grounds, 4.5);
        let mut step = 1;
        while used.contains(&resolved) && step <= 10 {
            let mixed = mix_str(color, s[(i + 1) % s.len()], (step as f64) / 12.0);
            resolved = readable_str(&mixed, &grounds, 4.5);
            step += 1;
        }
        used.insert(resolved.clone());
        t.insert(format!("viz-{}", i + 1), resolved);
    }

    t
}

fn build_preset(
    id: &str,
    name: &str,
    description: &str,
    source: Option<&str>,
    dark: Seed<'_>,
    light: Seed<'_>,
) -> ShSetPalettePreset {
    ShSetPalettePreset {
        id: id.into(),
        name: name.into(),
        description: description.into(),
        source: source.map(String::from),
        dark: derive_tokens(&dark, true),
        light: derive_tokens(&light, false),
    }
}

fn build_macos_preset() -> ShSetPalettePreset {
    let mut dark = derive_tokens(
        &Seed {
            bg: "#1e1e1e",
            surface: "#262626",
            text: "#e8e8e8",
            accent: "#0a84ff",
            series: [
                "#0a84ff", "#ff9f0a", "#30d158", "#ffd60a", "#ff375f", "#64d2ff", "#bf5af2",
                "#ff453a",
            ],
        },
        true,
    );
    for (k, v) in [
        ("border", "#3a3a3a"),
        ("border-subtle", "#303030"),
        ("border-row", "#2b2b2b"),
        ("border-strong", "#4d4d4d"),
        ("bg-sidebar", "#232323"),
        ("bg-panel", "#222222"),
    ] {
        dark.insert(k.into(), v.into());
    }

    let mut light = derive_tokens(
        &Seed {
            bg: "#ffffff",
            surface: "#f5f5f5",
            text: "#262626",
            accent: "#007aff",
            series: [
                "#007aff", "#ff9500", "#34c759", "#ffcc00", "#ff2d55", "#32ade6", "#af52de",
                "#ff3b30",
            ],
        },
        false,
    );
    for (k, v) in [
        ("border", "#d9d9d9"),
        ("border-subtle", "#e4e4e4"),
        ("border-row", "#ececec"),
        ("border-strong", "#c4c4c4"),
        ("bg-sidebar", "#f7f7f7"),
        ("bg-panel", "#fafafa"),
    ] {
        light.insert(k.into(), v.into());
    }

    ShSetPalettePreset {
        id: "macos".into(),
        name: "macOS".into(),
        description: "Vesper default · matches your Mac & accent".into(),
        source: None,
        dark,
        light,
    }
}

fn build_studio_preset(
    id: &str,
    name: &str,
    description: &str,
    dark_sidebar: &str,
    dark_panel: &str,
    dark_accent: &str,
    light_sidebar: &str,
    light_panel: &str,
    light_accent: &str,
) -> ShSetPalettePreset {
    let mut dark = derive_tokens(
        &Seed {
            bg: "#18181b",
            surface: "#202026",
            text: "#f7f7fa",
            accent: dark_accent,
            series: [
                "#8ec5fc", "#eab062", "#56cba7", "#f0c669", "#f49aba", "#6cc7db", "#9b8afb",
                "#eb7579",
            ],
        },
        true,
    );
    for (k, v) in [
        ("bg", "#18181b"),
        ("bg-sidebar", dark_sidebar),
        ("bg-panel", dark_panel),
        ("surface", "#202026"),
        ("surface-raised", "#2a2a32"),
        ("surface-sunken", "#141418"),
        ("hover", "#222229"),
        ("selected", "#2a2a33"),
        ("segment-on", "#2a2a33"),
        ("command-on", "#2a2a33"),
        ("border", "#35353f"),
        ("border-subtle", "#282830"),
        ("border-row", "#222229"),
        ("border-strong", "#42424f"),
        ("text", "#f7f7fa"),
        ("text-2", "#d8d8e2"),
        ("text-secondary", "#bdbdc9"),
        ("text-tertiary", "#9292a0"),
        ("accent", dark_accent),
        ("state-done", "#56cba7"),
        ("state-human", "#eab062"),
        ("state-blocked", "#eb7579"),
        ("brand-violet", "#9b8afb"),
    ] {
        dark.insert(k.into(), v.into());
    }
    dark.insert(
        "text-on-accent".into(),
        readable_str("#11101a", &[dark_accent], 4.5),
    );
    dark.insert("accent-soft".into(), format!("{dark_accent}26"));

    let mut light = derive_tokens(
        &Seed {
            bg: "#ffffff",
            surface: "#f7f7f9",
            text: "#16161a",
            accent: light_accent,
            series: [
                "#3b63d6", "#a35b12", "#0e7a5f", "#9e720a", "#b83b6e", "#0e7c8c", "#5b46e5",
                "#c23545",
            ],
        },
        false,
    );
    for (k, v) in [
        ("bg", "#ffffff"),
        ("bg-sidebar", light_sidebar),
        ("bg-panel", light_panel),
        ("surface", "#f7f7f9"),
        ("surface-raised", "#f1f1f4"),
        ("surface-sunken", "#f4f4f6"),
        ("hover", "#f4f4f7"),
        ("selected", "#ededf1"),
        ("segment-on", "#ededf1"),
        ("command-on", "#ededf1"),
        ("border", "#dcdce2"),
        ("border-subtle", "#ececf0"),
        ("border-row", "#f0f0f4"),
        ("border-strong", "#c8c8d2"),
        ("text", "#16161a"),
        ("text-2", "#32323c"),
        ("text-secondary", "#4e4e5a"),
        ("text-tertiary", "#626270"),
        ("accent", light_accent),
        ("state-done", "#0e7a5f"),
        ("state-human", "#a35b12"),
        ("state-blocked", "#c23545"),
        ("brand-violet", "#5b46e5"),
    ] {
        light.insert(k.into(), v.into());
    }
    light.insert(
        "text-on-accent".into(),
        readable_str("#ffffff", &[light_accent], 4.5),
    );
    light.insert("accent-soft".into(), format!("{light_accent}22"));

    ShSetPalettePreset {
        id: id.into(),
        name: name.into(),
        description: description.into(),
        source: None,
        dark,
        light,
    }
}

fn presets_cache() -> &'static Vec<ShSetPalettePreset> {
    static PRESETS: OnceLock<Vec<ShSetPalettePreset>> = OnceLock::new();
    PRESETS.get_or_init(|| {
        vec![
            build_studio_preset(
                "evening-star",
                "Evening Star",
                "Vesper default · Nocturne indigo & starlight teal on calm charcoal",
                "#1a2038",
                "#1b273c",
                "#8ec5fc",
                "#e4ebf7",
                "#e7eff5",
                "#4b5ce7",
            ),
            build_studio_preset(
                "solstice",
                "Solstice",
                "Midnight indigo to warm horizon gold on calm charcoal",
                "#1a2034",
                "#22232f",
                "#e5be78",
                "#eaecf5",
                "#f3eee6",
                "#9a6510",
            ),
            build_studio_preset(
                "twilight",
                "Twilight",
                "Indigo & dusk plum atmospheric frame on calm charcoal",
                "#231b35",
                "#2d1f2e",
                "#a293fc",
                "#ebe7f5",
                "#f1eaf0",
                "#5b46e5",
            ),
            build_studio_preset(
                "graphite",
                "Graphite",
                "Pure neutral studio charcoal & alabaster",
                "#131316",
                "#1b1b20",
                "#8ec5fc",
                "#f7f7f8",
                "#fafafa",
                "#4b5ce7",
            ),
            build_macos_preset(),
            build_preset(
                "neutral",
                "Neutral",
                "Balanced grays · Violet accent",
                None,
                Seed {
                    bg: "#18181b",
                    surface: "#222226",
                    text: "#f4f4f5",
                    accent: "#9b8cff",
                    series: [
                        "#60a5fa", "#fb923c", "#4ade80", "#facc15", "#f472b6", "#22d3ee",
                        "#a78bfa", "#f87171",
                    ],
                },
                Seed {
                    bg: "#f5f5f7",
                    surface: "#ffffff",
                    text: "#18181b",
                    accent: "#5b4bd6",
                    series: [
                        "#2563eb", "#ea580c", "#16a34a", "#ca8a04", "#db2777", "#0891b2",
                        "#7c3aed", "#dc2626",
                    ],
                },
            ),
            ShSetPalettePreset {
                id: "dusk".into(),
                name: "Dusk".into(),
                description: "Vesper’s original violet".into(),
                source: None,
                dark: dusk_dark_map(),
                light: dusk_light_map(),
            },
            build_preset(
                "catppuccin",
                "Catppuccin",
                "Soft pastel · Mocha / Latte",
                Some("https://catppuccin.com/palette/?flavor=latte"),
                Seed {
                    bg: "#1e1e2e",
                    surface: "#313244",
                    text: "#cdd6f4",
                    accent: "#cba6f7",
                    series: [
                        "#89b4fa", "#fab387", "#a6e3a1", "#f9e2af", "#f5c2e7", "#94e2d5",
                        "#cba6f7", "#f38ba8",
                    ],
                },
                Seed {
                    bg: "#eff1f5",
                    surface: "#ffffff",
                    text: "#4c4f69",
                    accent: "#8839ef",
                    series: [
                        "#1e66f5", "#fe640b", "#40a02b", "#df8e1d", "#ea76cb", "#179299",
                        "#8839ef", "#d20f39",
                    ],
                },
            ),
            build_preset(
                "nord",
                "Nord",
                "Cool arctic blues",
                Some("https://www.nordtheme.com/"),
                Seed {
                    bg: "#2e3440",
                    surface: "#3b4252",
                    text: "#eceff4",
                    accent: "#88c0d0",
                    series: [
                        "#81a1c1", "#d08770", "#a3be8c", "#ebcb8b", "#b48ead", "#8fbcbb",
                        "#b48ead", "#bf616a",
                    ],
                },
                Seed {
                    bg: "#eceff4",
                    surface: "#e5e9f0",
                    text: "#2e3440",
                    accent: "#5e81ac",
                    series: [
                        "#5e81ac", "#d08770", "#a3be8c", "#ebcb8b", "#b48ead", "#8fbcbb",
                        "#b48ead", "#bf616a",
                    ],
                },
            ),
            build_preset(
                "dracula",
                "Dracula",
                "Purple nights · Alucard-inspired light",
                Some("https://draculatheme.com/contribute"),
                Seed {
                    bg: "#282a36",
                    surface: "#343746",
                    text: "#f8f8f2",
                    accent: "#bd93f9",
                    series: [
                        "#8be9fd", "#ffb86c", "#50fa7b", "#f1fa8c", "#ff79c6", "#8be9fd",
                        "#bd93f9", "#ff5555",
                    ],
                },
                Seed {
                    bg: "#fffbeb",
                    surface: "#ffffff",
                    text: "#1f1f1f",
                    accent: "#644ac9",
                    series: [
                        "#036a96", "#a34d14", "#14710a", "#846e15", "#a3144d", "#036a96",
                        "#644ac9", "#cb3a2a",
                    ],
                },
            ),
            build_preset(
                "gruvbox",
                "Gruvbox",
                "Warm retro earth tones",
                Some("https://github.com/morhetz/gruvbox"),
                Seed {
                    bg: "#282828",
                    surface: "#3c3836",
                    text: "#ebdbb2",
                    accent: "#fabd2f",
                    series: [
                        "#83a598", "#fe8019", "#b8bb26", "#fabd2f", "#d3869b", "#8ec07c",
                        "#d3869b", "#fb4934",
                    ],
                },
                Seed {
                    bg: "#fbf1c7",
                    surface: "#f2e5bc",
                    text: "#3c3836",
                    accent: "#af3a03",
                    series: [
                        "#076678", "#af3a03", "#79740e", "#b57614", "#8f3f71", "#427b58",
                        "#8f3f71", "#9d0006",
                    ],
                },
            ),
            build_preset(
                "solarized",
                "Solarized",
                "Balanced blue and cream",
                Some("https://ethanschoonover.com/solarized/"),
                Seed {
                    bg: "#002b36",
                    surface: "#073642",
                    text: "#fdf6e3",
                    accent: "#2aa198",
                    series: [
                        "#268bd2", "#cb4b16", "#859900", "#b58900", "#d33682", "#2aa198",
                        "#6c71c4", "#dc322f",
                    ],
                },
                Seed {
                    bg: "#fdf6e3",
                    surface: "#eee8d5",
                    text: "#073642",
                    accent: "#268bd2",
                    series: [
                        "#268bd2", "#cb4b16", "#859900", "#b58900", "#d33682", "#2aa198",
                        "#6c71c4", "#dc322f",
                    ],
                },
            ),
            build_preset(
                "rose-pine",
                "Rosé Pine",
                "Muted rose · Main / Dawn",
                Some("https://rosepinetheme.com/palette/"),
                Seed {
                    bg: "#191724",
                    surface: "#1f1d2e",
                    text: "#e0def4",
                    accent: "#c4a7e7",
                    series: [
                        "#9ccfd8", "#ebbcba", "#31748f", "#f6c177", "#eb6f92", "#9ccfd8",
                        "#c4a7e7", "#eb6f92",
                    ],
                },
                Seed {
                    bg: "#faf4ed",
                    surface: "#fffaf3",
                    text: "#575279",
                    accent: "#907aa9",
                    series: [
                        "#56949f", "#d7827e", "#286983", "#ea9d34", "#b4637a", "#56949f",
                        "#907aa9", "#b4637a",
                    ],
                },
            ),
            build_preset(
                "tokyo-night",
                "Tokyo Night",
                "City blues · Night / Day",
                Some("https://github.com/folke/tokyonight.nvim"),
                Seed {
                    bg: "#1a1b26",
                    surface: "#24283b",
                    text: "#c0caf5",
                    accent: "#7aa2f7",
                    series: [
                        "#7aa2f7", "#ff9e64", "#9ece6a", "#e0af68", "#bb9af7", "#7dcfff",
                        "#bb9af7", "#f7768e",
                    ],
                },
                Seed {
                    bg: "#e1e2e7",
                    surface: "#e9e9ed",
                    text: "#3760bf",
                    accent: "#2e7de9",
                    series: [
                        "#2e7de9", "#b15c00", "#587539", "#8c6c3e", "#9854f1", "#007197",
                        "#9854f1", "#f52a65",
                    ],
                },
            ),
            build_preset(
                "everforest",
                "Everforest",
                "Soft forest greens",
                Some("https://github.com/sainnhe/everforest/blob/master/README.md"),
                Seed {
                    bg: "#2d353b",
                    surface: "#343f44",
                    text: "#d3c6aa",
                    accent: "#a7c080",
                    series: [
                        "#7fbbb3", "#e69875", "#a7c080", "#dbbc7f", "#d699b6", "#83c092",
                        "#d699b6", "#e67e80",
                    ],
                },
                Seed {
                    bg: "#fdf6e3",
                    surface: "#f4f0d9",
                    text: "#5c6a72",
                    accent: "#8da101",
                    series: [
                        "#3a94c5", "#f57d26", "#8da101", "#dfa000", "#df69ba", "#35a77c",
                        "#df69ba", "#f85552",
                    ],
                },
            ),
            build_preset(
                "ayu",
                "Ayu",
                "Clean neutrals and amber",
                Some("https://github.com/ayu-theme/ayu-colors"),
                Seed {
                    bg: "#0b0e14",
                    surface: "#131721",
                    text: "#bfbdb6",
                    accent: "#e6b450",
                    series: [
                        "#59c2ff", "#ff8f40", "#aad94c", "#e6b450", "#d2a6ff", "#95e6cb",
                        "#d2a6ff", "#f07178",
                    ],
                },
                Seed {
                    bg: "#fafafa",
                    surface: "#ffffff",
                    text: "#5c6166",
                    accent: "#ff9940",
                    series: [
                        "#399ee6", "#fa8d3e", "#86b300", "#f2ae49", "#a37acc", "#4cbf99",
                        "#a37acc", "#f07171",
                    ],
                },
            ),
            build_preset(
                "flexoki",
                "Flexoki",
                "Printing inks on warm paper",
                Some("https://github.com/kepano/flexoki"),
                Seed {
                    bg: "#100f0f",
                    surface: "#1c1b1a",
                    text: "#cecdc3",
                    accent: "#da702c",
                    series: [
                        "#4385be", "#da702c", "#879a39", "#d0a215", "#ce5d97", "#3aa99f",
                        "#8b7ec8", "#d14d41",
                    ],
                },
                Seed {
                    bg: "#fffcf0",
                    surface: "#f2f0e5",
                    text: "#100f0f",
                    accent: "#bc5215",
                    series: [
                        "#205ea6", "#bc5215", "#66800b", "#ad8301", "#a02f6f", "#24837b",
                        "#5e409d", "#af3029",
                    ],
                },
            ),
            build_preset(
                "github",
                "GitHub",
                "Crisp neutral · Dark / Light Default",
                Some("https://primer.style/primitives"),
                Seed {
                    bg: "#0d1117",
                    surface: "#161b22",
                    text: "#e6edf3",
                    accent: "#58a6ff",
                    series: [
                        "#58a6ff", "#f0883e", "#3fb950", "#d29922", "#f778ba", "#39c5cf",
                        "#bc8cff", "#f85149",
                    ],
                },
                Seed {
                    bg: "#f6f8fa",
                    surface: "#ffffff",
                    text: "#1f2328",
                    accent: "#0969da",
                    series: [
                        "#0969da", "#bc4c00", "#1a7f37", "#9a6700", "#bf3989", "#1b7c83",
                        "#8250df", "#cf222e",
                    ],
                },
            ),
            build_preset(
                "one",
                "One",
                "Balanced slate · One Dark / Light",
                Some("https://github.com/atom/one-dark-ui"),
                Seed {
                    bg: "#21252b",
                    surface: "#282c34",
                    text: "#abb2bf",
                    accent: "#61afef",
                    series: [
                        "#61afef", "#d19a66", "#98c379", "#e5c07b", "#c678dd", "#56b6c2",
                        "#c678dd", "#e06c75",
                    ],
                },
                Seed {
                    bg: "#f0f0f3",
                    surface: "#ffffff",
                    text: "#383a42",
                    accent: "#4078f2",
                    series: [
                        "#4078f2", "#c18401", "#50a14f", "#986801", "#a626a4", "#0184bc",
                        "#a626a4", "#e45649",
                    ],
                },
            ),
            build_preset(
                "kanagawa",
                "Kanagawa",
                "Ink and parchment · Wave / Lotus",
                Some("https://github.com/rebelot/kanagawa.nvim"),
                Seed {
                    bg: "#1f1f28",
                    surface: "#2a2a37",
                    text: "#dcd7ba",
                    accent: "#7e9cd8",
                    series: [
                        "#7e9cd8", "#ffa066", "#76946a", "#dca561", "#d27e99", "#7aa89f",
                        "#957fb8", "#e46876",
                    ],
                },
                Seed {
                    bg: "#f2ecbc",
                    surface: "#f7f3d4",
                    text: "#545464",
                    accent: "#4d699b",
                    series: [
                        "#4d699b", "#cc6d00", "#6f894e", "#77713f", "#b35b79", "#597b75",
                        "#624c83", "#c84053",
                    ],
                },
            ),
            build_preset(
                "monokai-pro",
                "Monokai Pro",
                "Warm charcoal and vivid accents",
                Some("https://monokai.pro/"),
                Seed {
                    bg: "#2d2a2e",
                    surface: "#383539",
                    text: "#fcfcfa",
                    accent: "#ffd866",
                    series: [
                        "#78dce8", "#fc9867", "#a9dc76", "#ffd866", "#ff6188", "#78dce8",
                        "#ab9df2", "#ff6188",
                    ],
                },
                Seed {
                    bg: "#faf4f2",
                    surface: "#ffffff",
                    text: "#29242a",
                    accent: "#e16032",
                    series: [
                        "#1c8ca8", "#e16032", "#569c31", "#b58900", "#d6336c", "#1c8ca8",
                        "#7a5af5", "#d6336c",
                    ],
                },
            ),
            build_preset(
                "high-contrast",
                "High Contrast",
                "Maximum contrast · Dark / Light",
                None,
                Seed {
                    bg: "#000000",
                    surface: "#141416",
                    text: "#ffffff",
                    accent: "#6cb6ff",
                    series: [
                        "#6cb6ff", "#ffb757", "#56d364", "#f2cc60", "#ff9bce", "#76e3ea",
                        "#d2a8ff", "#ff7b72",
                    ],
                },
                Seed {
                    bg: "#f2f2f5",
                    surface: "#ffffff",
                    text: "#000000",
                    accent: "#0055cc",
                    series: [
                        "#0055cc", "#b34700", "#116329", "#7a5200", "#9e1c64", "#006875",
                        "#5e2ca5", "#b91c1c",
                    ],
                },
            ),
        ]
    })
}

fn preset_by_id(id: &str) -> Option<&'static ShSetPalettePreset> {
    presets_cache().iter().find(|p| p.id == id)
}

/// Returns all 22 built-in palette presets.
#[uniffi::export]
pub fn sh_set_palette_presets() -> Vec<ShSetPalettePreset> {
    presets_cache().clone()
}

/// Applies a macOS system accent color onto a resolved token map.
#[uniffi::export]
pub fn sh_set_palette_with_system_accent(
    tokens: HashMap<String, String>,
    accent: String,
    mode: String,
) -> HashMap<String, String> {
    if !is_opaque_hex_str(&accent) {
        return tokens;
    }
    let (Some(bg), Some(surface), Some(raised)) = (
        tokens.get("bg").cloned(),
        tokens.get("surface").cloned(),
        tokens.get("surface-raised").cloned(),
    ) else {
        return tokens;
    };
    let grounds = [bg.as_str(), surface.as_str(), raised.as_str()];
    let a = readable_str(&accent, &grounds, 3.0);
    let selected = mix_str(&surface, &accent, if mode == "dark" { 0.2 } else { 0.14 });
    let mut out = tokens;
    out.insert("accent".into(), a.clone());
    out.insert("accent-soft".into(), format!("{a}26"));
    out.insert("selected".into(), selected.clone());
    out.insert("segment-on".into(), selected.clone());
    out.insert("command-on".into(), selected);
    out.insert(
        "text-on-accent".into(),
        readable_str(&bg, &[a.as_str()], 4.5),
    );
    out
}

/// Resolves all raw CSS/theme tokens for an appearance preference and color mode (`"dark"` / `"light"`).
#[uniffi::export]
pub fn sh_set_palette_resolved_raw_tokens(
    preference: ShSetAppearancePreference,
    mode: String,
    system_accent: Option<String>,
) -> HashMap<String, String> {
    let base_id = if preference.palette == "custom" {
        preference.custom.base.as_str()
    } else {
        preference.palette.as_str()
    };
    let base = preset_by_id(base_id).unwrap_or(&presets_cache()[0]);
    let is_dark = mode == "dark";
    let mut t = if is_dark {
        base.dark.clone()
    } else {
        base.light.clone()
    };

    if preference.palette == "macos"
        && let Some(acc) = system_accent
        && is_opaque_hex_str(&acc)
    {
        return sh_set_palette_with_system_accent(t, acc, mode);
    }
    if preference.palette != "custom" {
        return t;
    }

    let overrides = if is_dark {
        &preference.custom.dark
    } else {
        &preference.custom.light
    };
    for (k, v) in overrides {
        t.insert(k.clone(), v.clone());
    }

    let surface = t.get("surface").cloned().unwrap_or_default();
    let text = t.get("text").cloned().unwrap_or_default();
    let accent = t.get("accent").cloned().unwrap_or_default();
    let bg = t.get("bg").cloned().unwrap_or_default();
    let raised = t.get("surface-raised").cloned().unwrap_or_default();
    let secondary = t.get("text-secondary").cloned().unwrap_or_default();
    let state_human = t.get("state-human").cloned().unwrap_or_default();
    let border = t.get("border").cloned().unwrap_or_default();

    let selected = overrides
        .get("selected")
        .cloned()
        .unwrap_or_else(|| mix_str(&surface, &accent, 0.14));

    let mut derived: HashMap<String, String> = HashMap::from([
        ("accent-soft".into(), format!("{accent}26")),
        ("row-hover".into(), mix_str(&surface, &text, 0.065)),
        ("hover".into(), mix_str(&surface, &text, 0.065)),
        ("selected".into(), mix_str(&surface, &accent, 0.14)),
        ("segment-on".into(), selected.clone()),
        ("command-on".into(), selected),
        (
            "text-on-accent".into(),
            readable_str(&bg, &[accent.as_str()], 4.5),
        ),
        (
            "approve-fg".into(),
            readable_str(&bg, &[state_human.as_str()], 4.5),
        ),
        ("viz-surface".into(), surface.clone()),
        ("viz-panel".into(), raised),
        ("viz-ink".into(), text),
        ("viz-muted".into(), secondary.clone()),
        ("viz-grid".into(), border),
        ("btn-secondary-bg".into(), surface.clone()),
        ("btn-outline-bg".into(), surface.clone()),
        ("search-bg".into(), surface.clone()),
    ]);

    let mut dependencies: HashMap<String, Vec<String>> = HashMap::from([
        ("accent-soft".into(), vec!["accent".into()]),
        ("row-hover".into(), vec!["surface".into(), "text".into()]),
        ("hover".into(), vec!["surface".into(), "text".into()]),
        ("selected".into(), vec!["surface".into(), "accent".into()]),
        (
            "segment-on".into(),
            vec!["surface".into(), "accent".into(), "selected".into()],
        ),
        (
            "command-on".into(),
            vec!["surface".into(), "accent".into(), "selected".into()],
        ),
        ("text-on-accent".into(), vec!["bg".into(), "accent".into()]),
        ("approve-fg".into(), vec!["bg".into(), "state-human".into()]),
        ("viz-surface".into(), vec!["surface".into()]),
        ("viz-panel".into(), vec!["surface-raised".into()]),
        ("viz-ink".into(), vec!["text".into()]),
        ("viz-muted".into(), vec!["text-secondary".into()]),
        ("viz-grid".into(), vec!["border".into()]),
        ("btn-secondary-bg".into(), vec!["surface".into()]),
        ("btn-outline-bg".into(), vec!["surface".into()]),
        ("search-bg".into(), vec!["surface".into()]),
    ]);

    for state in ["human", "blocked", "review", "done", "neutral"] {
        let color = if state == "neutral" {
            secondary.clone()
        } else {
            t.get(&format!("state-{state}"))
                .cloned()
                .unwrap_or_default()
        };
        let bg_key = format!("pill-{state}-bg");
        let fg_key = format!("pill-{state}-fg");
        let pill_bg = mix_str(&surface, &color, 0.12);
        let effective_bg = overrides
            .get(&bg_key)
            .map(String::as_str)
            .unwrap_or(pill_bg.as_str());
        let pill_fg = readable_str(&color, &[effective_bg], 4.5);
        derived.insert(bg_key.clone(), pill_bg);
        derived.insert(fg_key.clone(), pill_fg);

        let dep_color = if state == "neutral" {
            "text-secondary".to_string()
        } else {
            format!("state-{state}")
        };
        let deps = vec!["surface".to_string(), dep_color];
        let mut fg_deps = deps.clone();
        fg_deps.push(bg_key.clone());
        dependencies.insert(bg_key, deps);
        dependencies.insert(fg_key, fg_deps);
    }

    for (key, value) in derived {
        if let Some(deps) = dependencies.get(&key)
            && deps.iter().any(|d| overrides.contains_key(d))
        {
            t.insert(key, value);
        }
    }
    for (k, v) in overrides {
        t.insert(k.clone(), v.clone());
    }
    t
}

/// Checks foreground/background token pairs against WCAG AA (4.5:1) and returns any warnings.
#[uniffi::export]
pub fn sh_set_palette_contrast_warnings(
    tokens: HashMap<String, String>,
) -> Vec<ShSetContrastWarning> {
    let mut pairs: Vec<(String, &'static str, &'static str)> = Vec::new();
    for bg in [
        "bg",
        "surface",
        "surface-raised",
        "btn-secondary-bg",
        "btn-outline-bg",
    ] {
        for fg in ["text", "text-2", "text-secondary", "text-tertiary"] {
            let name = format!(
                "{} on {}",
                sh_set_palette_token_title(fg.into()),
                sh_set_palette_token_title(bg.into())
            );
            pairs.push((name, fg, bg));
        }
    }
    pairs.push(("Button text on accent".into(), "text-on-accent", "accent"));
    pairs.push(("Approval button text".into(), "approve-fg", "state-human"));
    pairs.push(("Diagram text".into(), "viz-ink", "viz-panel"));
    pairs.push(("Diagram secondary text".into(), "viz-muted", "viz-surface"));

    let mut warnings = Vec::new();
    for (name, fg_key, bg_key) in pairs {
        let (Some(fg), Some(bg)) = (tokens.get(fg_key), tokens.get(bg_key)) else {
            continue;
        };
        if !is_opaque_hex_str(fg) || !is_opaque_hex_str(bg) {
            continue;
        }
        let ratio = contrast_str(fg, bg);
        if ratio < 4.5 {
            warnings.push(ShSetContrastWarning { name, ratio });
        }
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_22_presets_cover_complete_color_contract_and_contrast() {
        let presets = sh_set_palette_presets();
        assert_eq!(presets.len(), 22);
        assert_eq!(presets[0].id, "evening-star");
        let unique_ids: HashSet<&str> = presets.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(unique_ids.len(), 22);

        let mut expected_keys: Vec<String> = presets[0].dark.keys().cloned().collect();
        expected_keys.sort();
        let color_keys = color_keys_slice();

        for preset in &presets {
            for mode in ["light", "dark"] {
                let resolved = sh_set_palette_resolved_raw_tokens(
                    ShSetAppearancePreference {
                        mode: mode.into(),
                        palette: preset.id.clone(),
                        ..Default::default()
                    },
                    mode.into(),
                    None,
                );
                let mut keys: Vec<String> = resolved.keys().cloned().collect();
                keys.sort();
                assert_eq!(keys, expected_keys, "{} {}", preset.id, mode);

                for key in color_keys {
                    assert!(
                        is_hex_str(resolved.get(key).map(String::as_str).unwrap_or("")),
                        "{} {} {}",
                        preset.id,
                        mode,
                        key
                    );
                }

                let series: Vec<&String> = (1..=8)
                    .filter_map(|i| resolved.get(&format!("viz-{i}")))
                    .collect();
                let unique_series: HashSet<&String> = series.iter().copied().collect();
                assert_eq!(unique_series.len(), 8, "{} {} viz unique", preset.id, mode);
                for color in series {
                    assert!(is_opaque_hex_str(color));
                }

                if preset.id != "dusk" {
                    for fg in [
                        "text",
                        "text-2",
                        "text-secondary",
                        "text-tertiary",
                        "state-human",
                        "state-blocked",
                        "state-done",
                    ] {
                        for bg in ["bg", "surface", "surface-raised"] {
                            assert!(
                                contrast_str(&resolved[fg], &resolved[bg]) >= 4.5,
                                "{} {} {} on {}",
                                preset.id,
                                mode,
                                fg,
                                bg
                            );
                        }
                    }
                    assert!(contrast_str(&resolved["text-on-accent"], &resolved["accent"]) >= 4.5);
                    assert!(contrast_str(&resolved["approve-fg"], &resolved["state-human"]) >= 4.5);
                }
            }
        }
    }

    #[test]
    fn macos_preset_and_system_accent_derivation() {
        let mac = preset_by_id("macos").unwrap();
        assert_eq!(mac.dark["bg"], "#1e1e1e");
        assert_eq!(mac.light["bg"], "#ffffff");

        for mode in ["dark", "light"] {
            let tokens = sh_set_palette_resolved_raw_tokens(
                ShSetAppearancePreference {
                    palette: "macos".into(),
                    ..Default::default()
                },
                mode.into(),
                Some("#ff9500".into()),
            );
            assert!(contrast_str(&tokens["accent"], &tokens["bg"]) >= 3.0);
            assert_eq!(tokens["accent-soft"], format!("{}26", tokens["accent"]));
            assert_eq!(tokens["segment-on"], tokens["selected"]);
            assert!(contrast_str(&tokens["text-on-accent"], &tokens["accent"]) >= 4.5);
            let base_bg = if mode == "dark" {
                &mac.dark["bg"]
            } else {
                &mac.light["bg"]
            };
            assert_eq!(&tokens["bg"], base_bg);
        }

        assert_eq!(
            sh_set_palette_with_system_accent(mac.dark.clone(), "orange".into(), "dark".into()),
            mac.dark
        );
    }

    #[test]
    fn custom_overrides_preserve_base_and_recompute_dependents() {
        let nord = preset_by_id("nord").unwrap();
        assert_eq!(
            sh_set_palette_resolved_raw_tokens(
                ShSetAppearancePreference {
                    palette: "custom".into(),
                    custom: ShSetCustomPaletteOverrides {
                        base: "nord".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                "dark".into(),
                None
            ),
            nord.dark
        );

        let custom = ShSetAppearancePreference {
            palette: "custom".into(),
            custom: ShSetCustomPaletteOverrides {
                base: "nord".into(),
                dark: HashMap::from([
                    ("surface".into(), "#182128".into()),
                    ("accent".into(), "#aabbcc".into()),
                    ("state-human".into(), "#aabbcc".into()),
                    ("viz-panel".into(), "#123456".into()),
                ]),
                light: HashMap::from([("bg".into(), "#fff0ee".into())]),
            },
            ..Default::default()
        };
        let dark = sh_set_palette_resolved_raw_tokens(custom.clone(), "dark".into(), None);
        let light = sh_set_palette_resolved_raw_tokens(custom, "light".into(), None);

        assert_eq!(dark["surface"], "#182128");
        assert_eq!(dark["viz-surface"], dark["surface"]);
        assert_eq!(dark["viz-panel"], "#123456");
        assert_eq!(dark["accent-soft"], "#aabbcc26");
        assert!(contrast_str(&dark["text-on-accent"], &dark["accent"]) >= 4.5);
        assert_ne!(dark["pill-human-bg"], nord.dark["pill-human-bg"]);
        assert_eq!(light["bg"], "#fff0ee");
        assert_eq!(light["surface"], nord.light["surface"]);
    }

    #[test]
    fn export_and_import_validate_40kb_cap_and_sanitize() {
        let pref = ShSetAppearancePreference {
            mode: "light".into(),
            palette: "custom".into(),
            text_size: "large".into(),
            custom: ShSetCustomPaletteOverrides {
                base: "gruvbox".into(),
                dark: HashMap::from([("accent".into(), "#fabd2f".into())]),
                light: HashMap::new(),
            },
            ..Default::default()
        };
        let exported = sh_set_export_palette_json(pref.clone());
        let preserving = ShSetAppearancePreference {
            mode: "dark".into(),
            palette: "neutral".into(),
            text_size: "larger".into(),
            ..Default::default()
        };
        let ShSetPaletteImportResult::Ok {
            preference: imported,
        } = sh_set_import_palette_json(exported.into_bytes(), preserving)
        else {
            panic!("expected Ok");
        };
        assert_eq!(imported.palette, "custom");
        assert_eq!(imported.custom.base, "gruvbox");
        assert_eq!(
            imported.custom.dark,
            HashMap::from([("accent".into(), "#fabd2f".into())])
        );
        assert_eq!(imported.mode, "dark");
        assert_eq!(imported.text_size, "larger");

        let too_big = vec![b'a'; 40_001];
        assert_eq!(
            sh_set_import_palette_json(too_big, pref.clone()),
            ShSetPaletteImportResult::TooLarge
        );

        let hostile = r##"{"version":1,"palette":"custom","custom":{"base":"unknown","dark":{"bg":"red; evil()","text":"#ABCDEF","unknown-key":"#123456"}}}"##;
        let ShSetPaletteImportResult::Ok {
            preference: cleaned,
        } = sh_set_import_palette_json(hostile.as_bytes().to_vec(), pref.clone())
        else {
            panic!("expected Ok");
        };
        assert_eq!(cleaned.custom.base, "evening-star");
        assert_eq!(
            cleaned.custom.dark,
            HashMap::from([("text".into(), "#abcdef".into())])
        );
        assert!(cleaned.custom.light.is_empty());

        let wrong_version = r#"{"version":2,"palette":"nord"}"#;
        assert_eq!(
            sh_set_import_palette_json(wrong_version.as_bytes().to_vec(), pref),
            ShSetPaletteImportResult::InvalidFormat
        );
    }

    #[test]
    fn contrast_warnings_and_text_size_helpers() {
        let low = ShSetAppearancePreference {
            palette: "custom".into(),
            custom: ShSetCustomPaletteOverrides {
                base: "neutral".into(),
                dark: HashMap::from([
                    ("bg".into(), "#18181b".into()),
                    ("text".into(), "#202024".into()),
                ]),
                light: HashMap::new(),
            },
            ..Default::default()
        };
        let tokens = sh_set_palette_resolved_raw_tokens(low, "dark".into(), None);
        let warnings = sh_set_palette_contrast_warnings(tokens);
        assert!(!warnings.is_empty());
        assert!(
            warnings
                .iter()
                .any(|w| w.name.contains("Text on Background"))
        );

        assert_eq!(sh_set_text_size_step_in("default".into()), "large");
        assert_eq!(sh_set_text_size_step_in("xxxlarge".into()), "xxxlarge");
        assert_eq!(sh_set_text_size_step_out("xsmall".into()), "xsmall");
        assert_eq!(sh_set_clamp_content_text_scale(f64::NAN), 1.0);
        assert_eq!(sh_set_clamp_content_text_scale(2.5), 1.75);
        assert_eq!(sh_set_chat_avatar_resolved("large".into(), true), "medium");
        assert_eq!(sh_set_chat_avatar_resolved("large".into(), false), "large");
    }
}
