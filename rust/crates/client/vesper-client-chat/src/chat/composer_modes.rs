//! Chat composer send modes, capability-driven copy, dictation anchor/compose, harness usage
//! formatting, model/effort picker labels, and responsive controls layout solver
//! (`ChatComposerLogic.swift`).

use super::push_placement::parse_iso_millis;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatSendMode {
    Send,
    Queue,
    Steer,
    Aside,
    Interrupt,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatSendModeMeta {
    pub label: String,
    pub action_label: String,
    pub hint: String,
    pub system_image: String,
    pub send_button_system_image: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatDictationReleaseAction {
    StopAndCommit,
    KeepListening,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatDictationAnchor {
    pub prefix: String,
    pub suffix: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatDictationComposeResult {
    pub text: String,
    pub cursor_utf16: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatUsageTone {
    Normal,
    Warn,
    Limited,
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize, uniffi::Record)]
pub struct CcChatUsageWindowInput {
    pub id: String,
    pub label: String,
    pub used_percent: f64,
    pub resets_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize, uniffi::Record)]
pub struct CcChatHarnessActivityInput {
    pub harness: String,
    pub label: String,
    pub connected: bool,
    pub usage_available: bool,
    pub usage_checking: bool,
    pub limited_until: Option<String>,
    pub plan: Option<String>,
    pub running: i64,
    pub windows: Vec<CcChatUsageWindowInput>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CcChatRailUsageRow {
    pub id: String,
    pub title: String,
    pub value: String,
    pub fraction: Option<f64>,
    pub tone: CcChatUsageTone,
    pub unavailable: bool,
    pub sub: Option<String>,
    pub meta: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatControlGroup {
    LeadingTool,
    LeadingPicker,
    TrailingPicker,
    Usage,
    RunningMode,
    TrailingAction,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct CcChatControlItem {
    pub group: CcChatControlGroup,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct CcChatControlFrame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CcChatControlLayoutResult {
    pub width: f64,
    pub height: f64,
    pub frames: Vec<CcChatControlFrame>,
    pub is_compact: bool,
}

#[uniffi::export]
pub fn cc_chat_send_mode_meta(mode: CcChatSendMode) -> CcChatSendModeMeta {
    match mode {
        CcChatSendMode::Send => CcChatSendModeMeta {
            label: "Send".into(),
            action_label: "Send".into(),
            hint: "Send message".into(),
            system_image: "arrow.up".into(),
            send_button_system_image: "arrow.up".into(),
        },
        CcChatSendMode::Queue => CcChatSendModeMeta {
            label: "Queue".into(),
            action_label: "Queue".into(),
            hint: "Send this once the current reply ends".into(),
            system_image: "clock".into(),
            send_button_system_image: "arrow.up".into(),
        },
        CcChatSendMode::Steer => CcChatSendModeMeta {
            label: "Steer".into(),
            action_label: "Steer".into(),
            hint: "Steer the active reply mid-turn without losing progress".into(),
            system_image: "safari".into(),
            send_button_system_image: "safari".into(),
        },
        CcChatSendMode::Aside => CcChatSendModeMeta {
            label: "Aside".into(),
            action_label: "Ask aside".into(),
            hint: "Ask about the current reply without stopping it".into(),
            system_image: "arrow.triangle.branch".into(),
            send_button_system_image: "arrow.triangle.branch".into(),
        },
        CcChatSendMode::Interrupt => CcChatSendModeMeta {
            label: "Interrupt".into(),
            action_label: "Interrupt".into(),
            hint: "Stop the reply and answer this together with your last message".into(),
            system_image: "bolt".into(),
            send_button_system_image: "bolt".into(),
        },
    }
}

#[uniffi::export]
pub fn cc_chat_send_mode_placeholder(mode: CcChatSendMode, persona_name: String) -> String {
    match mode {
        CcChatSendMode::Send => {
            format!("Message {persona_name}… (/ for commands, @ for personas)")
        }
        CcChatSendMode::Queue => {
            format!("Queue a follow-up for when {persona_name} finishes…")
        }
        CcChatSendMode::Steer => {
            format!("Steer {persona_name} mid-turn without discarding work…")
        }
        CcChatSendMode::Aside => {
            format!("Ask on the side. {persona_name} keeps working…")
        }
        CcChatSendMode::Interrupt => {
            format!("Stop {persona_name} and steer it…")
        }
    }
}

#[uniffi::export]
pub fn cc_chat_send_mode_cycled(mode: CcChatSendMode, backward: bool) -> CcChatSendMode {
    const RUNNING: [CcChatSendMode; 4] = [
        CcChatSendMode::Queue,
        CcChatSendMode::Steer,
        CcChatSendMode::Aside,
        CcChatSendMode::Interrupt,
    ];
    let Some(idx) = RUNNING.iter().position(|&m| m == mode) else {
        return if backward {
            RUNNING[RUNNING.len() - 1]
        } else {
            RUNNING[0]
        };
    };
    let step = if backward { RUNNING.len() - 1 } else { 1 };
    RUNNING[(idx + step) % RUNNING.len()]
}

#[uniffi::export]
pub fn cc_chat_composer_resolve_send_mode(
    is_running: bool,
    preferred_while_running: CcChatSendMode,
    parsed_command_name: Option<String>,
) -> CcChatSendMode {
    if let Some(name) = parsed_command_name {
        match name.as_str() {
            "steer" => {
                return if is_running {
                    CcChatSendMode::Steer
                } else {
                    CcChatSendMode::Send
                };
            }
            "queue" => {
                return if is_running {
                    CcChatSendMode::Queue
                } else {
                    CcChatSendMode::Send
                };
            }
            "aside" => return CcChatSendMode::Aside,
            _ => {}
        }
    }
    if !is_running {
        return CcChatSendMode::Send;
    }
    if preferred_while_running == CcChatSendMode::Send {
        CcChatSendMode::Queue
    } else {
        preferred_while_running
    }
}

#[uniffi::export]
pub fn cc_chat_composer_text_only_validation_error(
    mode: CcChatSendMode,
    has_attachments: bool,
    has_context_chips: bool,
    research_mode: bool,
) -> Option<String> {
    if !matches!(
        mode,
        CcChatSendMode::Queue | CcChatSendMode::Steer | CcChatSendMode::Aside
    ) {
        return None;
    }
    if !has_attachments && !has_context_chips && !research_mode {
        return None;
    }
    let subject = match mode {
        CcChatSendMode::Aside => "An aside",
        CcChatSendMode::Steer => "A steer",
        _ => "A follow-up",
    };
    Some(format!(
        "{subject} is text only: remove the context and files, or pick Interrupt to send them now."
    ))
}

#[uniffi::export]
pub fn cc_chat_capability_mode_label(mode: CcChatSendMode, supports_steer: bool) -> String {
    if mode == CcChatSendMode::Steer && !supports_steer {
        "Redirect".into()
    } else {
        cc_chat_send_mode_meta(mode).label
    }
}

#[uniffi::export]
pub fn cc_chat_capability_action_label(mode: CcChatSendMode, supports_steer: bool) -> String {
    if mode == CcChatSendMode::Steer && !supports_steer {
        "Interrupt & Steer".into()
    } else {
        cc_chat_send_mode_meta(mode).action_label
    }
}

#[uniffi::export]
pub fn cc_chat_capability_mode_hint(mode: CcChatSendMode, supports_steer: bool) -> String {
    if mode == CcChatSendMode::Steer && !supports_steer {
        "This harness can\u{2019}t steer mid-turn; sending interrupts the current turn and redirects it".into()
    } else {
        cc_chat_send_mode_meta(mode).hint
    }
}

#[uniffi::export]
pub fn cc_chat_capability_placeholder(
    mode: CcChatSendMode,
    persona_name: String,
    supports_steer: bool,
) -> String {
    if mode == CcChatSendMode::Steer && !supports_steer {
        format!("Interrupt {persona_name} and redirect this turn\u{2026}")
    } else {
        cc_chat_send_mode_placeholder(mode, persona_name)
    }
}

#[uniffi::export]
pub fn cc_chat_capability_attachment_help(supports_vision: bool) -> String {
    if supports_vision {
        "Attach files or images".into()
    } else {
        "Attach text/document files (image vision isn\u{2019}t supported on this offline harness)"
            .into()
    }
}

#[uniffi::export]
pub fn cc_chat_capability_live_diff_status(is_running: bool, supports_steer: bool) -> String {
    if !is_running {
        return "Latest turn snapshot".into();
    }
    if supports_steer {
        "Streaming live changes — click any diff line to steer".into()
    } else {
        "Streaming live changes — click any diff line to interrupt & steer".into()
    }
}

#[uniffi::export]
pub fn cc_chat_capability_diff_line_steer_help(
    path: String,
    line: i64,
    supports_steer: bool,
) -> String {
    if supports_steer {
        format!("Queue mid-turn steer anchored at {path}:{line}")
    } else {
        format!(
            "Interrupt turn and redirect anchored at {path}:{line} (in-flight steer unavailable on this harness)"
        )
    }
}

#[uniffi::export]
pub fn cc_chat_capability_offline_tier_badge(
    offline_tier: bool,
    vision: bool,
    subagents: bool,
    steer: bool,
    native_skills: bool,
) -> Option<String> {
    if !offline_tier {
        return None;
    }
    let mut notes = Vec::new();
    if !vision {
        notes.push("no vision");
    }
    if !subagents {
        notes.push("no subagents");
    }
    if !steer {
        notes.push("interrupt-only steer");
    }
    if !native_skills {
        notes.push("no native skills");
    }
    if notes.is_empty() {
        Some("Offline tier".into())
    } else {
        Some(format!("Offline tier ({})", notes.join(", ")))
    }
}

// MARK: - Dictation

const HOLD_THRESHOLD_SECONDS: f64 = 0.28;

#[uniffi::export]
pub fn cc_chat_dictation_release_action(
    elapsed_seconds: f64,
    was_listening_before_press: bool,
) -> CcChatDictationReleaseAction {
    if was_listening_before_press || elapsed_seconds >= HOLD_THRESHOLD_SECONDS {
        CcChatDictationReleaseAction::StopAndCommit
    } else {
        CcChatDictationReleaseAction::KeepListening
    }
}

fn utf16_to_byte(text: &str, u16_offset: usize) -> usize {
    let mut pos = 0usize;
    for (idx, ch) in text.char_indices() {
        if pos >= u16_offset {
            return idx;
        }
        pos += ch.len_utf16();
    }
    text.len()
}

#[uniffi::export]
pub fn cc_chat_dictation_anchor(text: String, cursor_utf16: i64) -> CcChatDictationAnchor {
    let total = text.encode_utf16().count();
    let clamped = (cursor_utf16.max(0) as usize).min(total);
    let split = utf16_to_byte(&text, clamped);
    CcChatDictationAnchor {
        prefix: text[..split].to_string(),
        suffix: text[split..].to_string(),
    }
}

#[uniffi::export]
pub fn cc_chat_dictation_compose(
    anchor: CcChatDictationAnchor,
    spoken: String,
) -> CcChatDictationComposeResult {
    let trimmed = spoken.trim();
    if trimmed.is_empty() {
        let cursor = anchor.prefix.encode_utf16().count() as i64;
        return CcChatDictationComposeResult {
            text: format!("{}{}", anchor.prefix, anchor.suffix),
            cursor_utf16: cursor,
        };
    }
    let needs_leading = anchor
        .prefix
        .chars()
        .next_back()
        .map(|c| !c.is_whitespace())
        .unwrap_or(false);
    let needs_trailing = anchor
        .suffix
        .chars()
        .next()
        .map(|c| !c.is_whitespace())
        .unwrap_or(false);
    let leading = if needs_leading { " " } else { "" };
    let trailing = if needs_trailing { " " } else { "" };
    let combined = format!(
        "{}{leading}{trimmed}{trailing}{}",
        anchor.prefix, anchor.suffix
    );
    let cursor = anchor.prefix.encode_utf16().count()
        + leading.encode_utf16().count()
        + trimmed.encode_utf16().count();
    CcChatDictationComposeResult {
        text: combined,
        cursor_utf16: cursor as i64,
    }
}

// MARK: - Harness Usage

#[uniffi::export]
pub fn cc_chat_harness_usage_compact_badge(activity: CcChatHarnessActivityInput) -> String {
    if !activity.connected {
        return "Offline".into();
    }
    if activity.limited_until.is_some() {
        return "Limited".into();
    }
    if activity.usage_checking && activity.windows.is_empty() {
        return "Checking…".into();
    }
    if let Some(primary) = activity.windows.first() {
        return format!("{}%", primary.used_percent.round() as i64);
    }
    if activity.running > 0 {
        format!("{} active", activity.running)
    } else {
        "Ready".into()
    }
}

#[uniffi::export]
pub fn cc_chat_harness_usage_rail_rows(
    activity: CcChatHarnessActivityInput,
    now_secs: f64,
) -> Vec<CcChatRailUsageRow> {
    if !activity.usage_available {
        return vec![CcChatRailUsageRow {
            id: format!("{}:unavailable", activity.harness),
            title: activity.label,
            value: if activity.connected {
                "Connected".into()
            } else {
                "Offline".into()
            },
            fraction: None,
            tone: CcChatUsageTone::Normal,
            unavailable: true,
            sub: Some(if activity.usage_checking {
                "Checking plan allowance…".into()
            } else {
                "Plan allowance not reported for this harness.".into()
            }),
            meta: None,
        }];
    }

    if activity.windows.is_empty() {
        let is_limited = activity.limited_until.is_some();
        return vec![CcChatRailUsageRow {
            id: format!("{}:empty", activity.harness),
            title: activity.label,
            value: if is_limited { "Limited" } else { "Ready" }.into(),
            fraction: None,
            tone: if is_limited {
                CcChatUsageTone::Limited
            } else {
                CcChatUsageTone::Normal
            },
            unavailable: true,
            sub: activity
                .limited_until
                .as_deref()
                .map(|iso| format!("Limited until {}", reset_label(iso, now_secs))),
            meta: None,
        }];
    }

    let plan_cap = activity
        .plan
        .as_deref()
        .filter(|p| !p.is_empty())
        .map(capitalize_first);

    activity
        .windows
        .iter()
        .map(|window| {
            let clamped = window.used_percent.clamp(0.0, 100.0);
            let tone = if activity.limited_until.is_some() || clamped >= 100.0 {
                CcChatUsageTone::Limited
            } else if clamped >= 80.0 {
                CcChatUsageTone::Warn
            } else {
                CcChatUsageTone::Normal
            };
            let mut meta = Vec::new();
            if let Some(ref p) = plan_cap {
                meta.push(p.clone());
            }
            if let Some(ref resets_at) = window.resets_at {
                meta.push(format!("Resets {}", reset_label(resets_at, now_secs)));
            }
            CcChatRailUsageRow {
                id: format!("{}:{}", activity.harness, window.id),
                title: window.label.clone(),
                value: format!("{}%", clamped.round() as i64),
                fraction: Some(clamped / 100.0),
                tone,
                unavailable: false,
                sub: None,
                meta: if meta.is_empty() { None } else { Some(meta) },
            }
        })
        .collect()
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out: String = first.to_uppercase().collect();
    out.push_str(&chars.as_str().to_lowercase());
    out
}

fn reset_label(iso: &str, now_secs: f64) -> String {
    let Some(target_ms) = parse_iso_millis(iso) else {
        return iso.to_string();
    };
    let seconds = (((target_ms as f64) / 1000.0) - now_secs).max(0.0) as i64;
    if seconds < 60 {
        return "soon".into();
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("in {minutes}m");
    }
    let hours = minutes / 60;
    if hours < 24 {
        let rem = minutes % 60;
        return if rem > 0 {
            format!("in {hours}h {rem}m")
        } else {
            format!("in {hours}h")
        };
    }
    format!("in {}d", hours / 24)
}

// MARK: - Model & Effort Picker

#[uniffi::export]
pub fn cc_chat_picker_effort_label(effort_raw: String) -> String {
    match effort_raw.to_ascii_lowercase().as_str() {
        "low" => "Low".into(),
        "medium" => "Medium".into(),
        "high" => "High".into(),
        "xhigh" => "Extra high".into(),
        "max" => "Max".into(),
        _ => capitalize_first(&effort_raw),
    }
}

// MARK: - Responsive Composer Controls Layout

#[uniffi::export(default(spacing = 6.0, row_spacing = 6.0, min_gap = 8.0))]
pub fn cc_chat_composer_controls_layout(
    items: Vec<CcChatControlItem>,
    available_width: Option<f64>,
    spacing: f64,
    row_spacing: f64,
    min_gap: f64,
) -> CcChatControlLayoutResult {
    let items: Vec<CcChatControlItem> = items
        .into_iter()
        .map(|it| CcChatControlItem {
            group: it.group,
            width: it.width.max(0.0),
            height: it.height.max(0.0),
        })
        .collect();

    if items.is_empty() {
        let w = available_width
            .filter(|v| v.is_finite())
            .map(|v| v.max(0.0))
            .unwrap_or(0.0);
        return CcChatControlLayoutResult {
            width: w,
            height: 0.0,
            frames: Vec::new(),
            is_compact: false,
        };
    }

    if let Some(aw) = available_width
        && aw.is_finite()
        && aw <= 0.0
    {
        let h = items.iter().map(|i| i.height).fold(0.0_f64, f64::max);
        let zero_frames = items
            .iter()
            .map(|i| CcChatControlFrame {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: i.height,
            })
            .collect();
        return CcChatControlLayoutResult {
            width: 0.0,
            height: h,
            frames: zero_frames,
            is_compact: true,
        };
    }

    let finite_width = available_width.filter(|&w| w.is_finite() && w > 0.0);

    let wide_left: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, it)| {
            matches!(
                it.group,
                CcChatControlGroup::LeadingTool | CcChatControlGroup::LeadingPicker
            )
        })
        .map(|(i, _)| i)
        .collect();
    let wide_right: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, it)| {
            matches!(
                it.group,
                CcChatControlGroup::TrailingPicker
                    | CcChatControlGroup::Usage
                    | CcChatControlGroup::RunningMode
                    | CcChatControlGroup::TrailingAction
            )
        })
        .map(|(i, _)| i)
        .collect();

    let left_width = row_natural_width(&wide_left, &items, spacing);
    let right_width = row_natural_width(&wide_right, &items, spacing);
    let middle_gap = if !wide_left.is_empty() && !wide_right.is_empty() {
        min_gap
    } else {
        0.0
    };
    let single_row_min = left_width + middle_gap + right_width;

    if finite_width.is_none() || single_row_min <= finite_width.unwrap_or(0.0) + 0.5 {
        let total_width = finite_width.unwrap_or(single_row_min);
        let row_height = items.iter().map(|i| i.height).fold(0.0_f64, f64::max);
        let mut frames = vec![
            CcChatControlFrame {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0,
            };
            items.len()
        ];

        let mut x = 0.0;
        for &idx in &wide_left {
            let item = items[idx];
            frames[idx] = CcChatControlFrame {
                x,
                y: (row_height - item.height) / 2.0,
                width: item.width,
                height: item.height,
            };
            x += item.width + spacing;
        }

        let mut rx = x.max(total_width - right_width);
        for &idx in &wide_right {
            let item = items[idx];
            frames[idx] = CcChatControlFrame {
                x: rx,
                y: (row_height - item.height) / 2.0,
                width: item.width,
                height: item.height,
            };
            rx += item.width + spacing;
        }

        return CcChatControlLayoutResult {
            width: total_width,
            height: row_height,
            frames,
            is_compact: false,
        };
    }

    let max_width = finite_width.unwrap();
    let by_group = |g: CcChatControlGroup| -> Vec<usize> {
        items
            .iter()
            .enumerate()
            .filter(|(_, it)| it.group == g)
            .map(|(i, _)| i)
            .collect()
    };
    let leading_tools = by_group(CcChatControlGroup::LeadingTool);
    let leading_pickers = by_group(CcChatControlGroup::LeadingPicker);
    let trailing_pickers = by_group(CcChatControlGroup::TrailingPicker);
    let usage_items = by_group(CcChatControlGroup::Usage);
    let running_modes = by_group(CcChatControlGroup::RunningMode);
    let trailing_actions = by_group(CcChatControlGroup::TrailingAction);

    let tools_width = row_natural_width(&leading_tools, &items, spacing);
    let mut actions_with_usage = usage_items.clone();
    actions_with_usage.extend(&trailing_actions);
    let actions_with_usage_width = row_natural_width(&actions_with_usage, &items, spacing);
    let actions_only_width = row_natural_width(&trailing_actions, &items, spacing);

    let gap_bottom_usage = if !leading_tools.is_empty() && !actions_with_usage.is_empty() {
        min_gap
    } else {
        0.0
    };
    let usage_fits_bottom = !usage_items.is_empty()
        && (tools_width + gap_bottom_usage + actions_with_usage_width <= max_width + 0.5);

    let mut upper_indices = leading_pickers;
    upper_indices.extend(&trailing_pickers);
    if !usage_fits_bottom {
        upper_indices.extend(&usage_items);
    }
    upper_indices.extend(&running_modes);

    let bottom_trailing = if usage_fits_bottom {
        actions_with_usage
    } else {
        trailing_actions
    };
    let bottom_trailing_width = if usage_fits_bottom {
        actions_with_usage_width
    } else {
        actions_only_width
    };

    let mut frames = vec![
        CcChatControlFrame {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        };
        items.len()
    ];
    let mut y = place_flow_rows(
        &upper_indices,
        &items,
        max_width,
        0.0,
        spacing,
        row_spacing,
        false,
        &mut frames,
    );

    let has_upper = !upper_indices.is_empty();
    let has_bottom = !leading_tools.is_empty() || !bottom_trailing.is_empty();
    if has_bottom {
        if has_upper {
            y += row_spacing;
        }
        let bottom_gap = if !leading_tools.is_empty() && !bottom_trailing.is_empty() {
            min_gap
        } else {
            0.0
        };
        if tools_width + bottom_gap + bottom_trailing_width <= max_width + 0.5 {
            let row_height = leading_tools
                .iter()
                .chain(bottom_trailing.iter())
                .map(|&i| items[i].height)
                .fold(0.0_f64, f64::max);
            let mut x = 0.0;
            for &idx in &leading_tools {
                let item = items[idx];
                let w = item.width.min(max_width);
                frames[idx] = CcChatControlFrame {
                    x,
                    y: y + (row_height - item.height) / 2.0,
                    width: w,
                    height: item.height,
                };
                x += w + spacing;
            }
            let mut rx = x.max(max_width - bottom_trailing_width);
            for &idx in &bottom_trailing {
                let item = items[idx];
                let w = item.width.min(max_width);
                frames[idx] = CcChatControlFrame {
                    x: rx,
                    y: y + (row_height - item.height) / 2.0,
                    width: w,
                    height: item.height,
                };
                rx += w + spacing;
            }
            y += row_height;
        } else {
            if !leading_tools.is_empty() {
                y = place_flow_rows(
                    &leading_tools,
                    &items,
                    max_width,
                    y,
                    spacing,
                    row_spacing,
                    false,
                    &mut frames,
                );
                if !bottom_trailing.is_empty() {
                    y += row_spacing;
                }
            }
            if !bottom_trailing.is_empty() {
                y = place_flow_rows(
                    &bottom_trailing,
                    &items,
                    max_width,
                    y,
                    spacing,
                    row_spacing,
                    true,
                    &mut frames,
                );
            }
        }
    }

    CcChatControlLayoutResult {
        width: max_width,
        height: y,
        frames,
        is_compact: true,
    }
}

fn row_natural_width(indices: &[usize], items: &[CcChatControlItem], spacing: f64) -> f64 {
    if indices.is_empty() {
        return 0.0;
    }
    let sum: f64 = indices.iter().map(|&i| items[i].width).sum();
    sum + spacing * ((indices.len() - 1) as f64)
}

#[allow(clippy::too_many_arguments)]
fn place_flow_rows(
    indices: &[usize],
    items: &[CcChatControlItem],
    max_width: f64,
    start_y: f64,
    spacing: f64,
    row_spacing: f64,
    trailing_align: bool,
    frames: &mut [CcChatControlFrame],
) -> f64 {
    if indices.is_empty() {
        return start_y;
    }
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut current_row: Vec<usize> = Vec::new();
    let mut current_width = 0.0;

    for &idx in indices {
        let w = items[idx].width.min(max_width);
        let needed = if current_row.is_empty() {
            w
        } else {
            current_width + spacing + w
        };
        if !current_row.is_empty() && needed > max_width + 0.5 {
            rows.push(current_row);
            current_row = vec![idx];
            current_width = w;
        } else {
            current_row.push(idx);
            current_width = needed;
        }
    }
    if !current_row.is_empty() {
        rows.push(current_row);
    }

    let mut y = start_y;
    for (row_offset, row) in rows.iter().enumerate() {
        if row_offset > 0 {
            y += row_spacing;
        }
        let row_height = row.iter().map(|&i| items[i].height).fold(0.0_f64, f64::max);
        let widths: Vec<f64> = row.iter().map(|&i| items[i].width.min(max_width)).collect();
        let used_width =
            widths.iter().sum::<f64>() + spacing * ((row.len().saturating_sub(1)) as f64);
        let mut x = if trailing_align {
            (max_width - used_width).max(0.0)
        } else {
            0.0
        };
        for (&idx, &w) in row.iter().zip(widths.iter()) {
            let h = items[idx].height;
            frames[idx] = CcChatControlFrame {
                x,
                y: y + (row_height - h) / 2.0,
                width: w,
                height: h,
            };
            x += w + spacing;
        }
        y += row_height;
    }
    y
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dock_window_without_optional_metadata_still_reports_a_limit() {
        let activity = serde_json::from_value::<CcChatHarnessActivityInput>(serde_json::json!({
            "harness":"codex", "label":"Codex", "connected":true, "running":0,
            "usage_available":true, "usage_checking":false,
            "limited_until":"2026-12-16T01:00:00Z",
            "windows":[{"id":"week", "kind":"weekly", "label":"Weekly", "used_percent":95.5}]
        }))
        .unwrap();
        assert_eq!(
            cc_chat_harness_usage_compact_badge(activity.clone()),
            "Limited"
        );
        let rows = cc_chat_harness_usage_rail_rows(activity, 0.);
        assert_eq!(rows[0].tone, CcChatUsageTone::Limited);
        assert_eq!(rows[0].value, "96%");
        assert_eq!(rows[0].meta, None);
    }

    #[test]
    fn send_mode_cycling_and_dictation_compose() {
        assert_eq!(
            cc_chat_send_mode_cycled(CcChatSendMode::Queue, false),
            CcChatSendMode::Steer
        );
        assert_eq!(
            cc_chat_send_mode_cycled(CcChatSendMode::Queue, true),
            CcChatSendMode::Interrupt
        );
        let anchor = cc_chat_dictation_anchor("Hello world".into(), 5);
        let res = cc_chat_dictation_compose(anchor, "there".into());
        assert_eq!(res.text, "Hello there world");
        assert_eq!(res.cursor_utf16, 11);
    }

    #[test]
    fn controls_layout_switches_to_compact_when_narrow() {
        let items = vec![
            CcChatControlItem {
                group: CcChatControlGroup::LeadingTool,
                width: 30.0,
                height: 28.0,
            },
            CcChatControlItem {
                group: CcChatControlGroup::LeadingPicker,
                width: 140.0,
                height: 28.0,
            },
            CcChatControlItem {
                group: CcChatControlGroup::TrailingAction,
                width: 70.0,
                height: 28.0,
            },
        ];
        let wide = cc_chat_composer_controls_layout(items.clone(), Some(400.0), 6.0, 6.0, 8.0);
        assert!(!wide.is_compact);
        assert_eq!(wide.height, 28.0);

        let narrow = cc_chat_composer_controls_layout(items, Some(180.0), 6.0, 6.0, 8.0);
        assert!(narrow.is_compact);
        assert!(narrow.height > 28.0);
    }
}
