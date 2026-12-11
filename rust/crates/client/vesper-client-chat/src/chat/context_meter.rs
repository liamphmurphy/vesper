//! Chat context meter token math, rollover presets, breakdown estimation, and reply folding
//! (`ChatContextMeterLogic.swift`).

use vesper_client_store::chat_stream::transcript::cs_strip_context;

pub const DEFAULT_AUTO_ROLLOVER_TOKENS: i64 = 160_000;
pub const MIN_AUTO_ROLLOVER_TOKENS: i64 = 50_000;
pub const MAX_AUTO_ROLLOVER_TOKENS: i64 = 1_000_000;
pub const SLIDER_STEP_TOKENS: i64 = 10_000;
pub const FOLD_CHAR_THRESHOLD: usize = 2400;
pub const FOLD_LINE_THRESHOLD: usize = 42;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatContextMeterTone {
    Neutral,
    Warning,
    Danger,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatRolloverPreset {
    pub id: String,
    pub label: String,
    pub value: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CcChatContextMeterState {
    pub tokens: i64,
    pub limit: i64,
    pub ratio: f64,
    pub tone: CcChatContextMeterTone,
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatContextBreakdownCategory {
    SystemPersona,
    Memory,
    SpaceKnowledge,
    AttachmentsTools,
    Conversation,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CcChatContextBreakdownSlice {
    pub category: CcChatContextBreakdownCategory,
    pub tokens: i64,
    pub share: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatContextBreakdownMessageInput {
    pub body_md: String,
    pub context_ref_count: i64,
    pub attachment_size_bytes: Vec<i64>,
}

#[uniffi::export]
pub fn cc_chat_context_breakdown_category_label(
    category: CcChatContextBreakdownCategory,
) -> String {
    match category {
        CcChatContextBreakdownCategory::SystemPersona => "System & Persona",
        CcChatContextBreakdownCategory::Memory => "Memory",
        CcChatContextBreakdownCategory::SpaceKnowledge => "Space & Knowledge",
        CcChatContextBreakdownCategory::AttachmentsTools => "Files & Tools",
        CcChatContextBreakdownCategory::Conversation => "Conversation",
    }
    .to_string()
}

#[uniffi::export]
pub fn cc_chat_context_default_preset_label(effective_default: Option<i64>) -> String {
    let eff = effective_default.unwrap_or(DEFAULT_AUTO_ROLLOVER_TOKENS);
    if eff <= 0 {
        "Default (Off)".to_string()
    } else {
        format!("Default ({})", format_tokens(eff))
    }
}

#[uniffi::export]
pub fn cc_chat_context_mode_presets(effective_default: Option<i64>) -> Vec<CcChatRolloverPreset> {
    vec![
        CcChatRolloverPreset {
            id: "default".into(),
            label: cc_chat_context_default_preset_label(effective_default),
            value: None,
        },
        CcChatRolloverPreset {
            id: "off".into(),
            label: "Off".into(),
            value: Some(0),
        },
    ]
}

#[uniffi::export]
pub fn cc_chat_context_clamped_slider_tokens(count: i64) -> i64 {
    let clamped = count.clamp(MIN_AUTO_ROLLOVER_TOKENS, MAX_AUTO_ROLLOVER_TOKENS);
    let stepped =
        ((clamped as f64) / (SLIDER_STEP_TOKENS as f64)).round() as i64 * SLIDER_STEP_TOKENS;
    stepped.clamp(MIN_AUTO_ROLLOVER_TOKENS, MAX_AUTO_ROLLOVER_TOKENS)
}

#[uniffi::export]
pub fn cc_chat_context_initial_slider_tokens(
    auto_rollover_tokens: Option<i64>,
    effective_limit: Option<i64>,
) -> i64 {
    if let Some(explicit) = auto_rollover_tokens
        && explicit > 0
    {
        return cc_chat_context_clamped_slider_tokens(explicit);
    }
    if let Some(effective) = effective_limit
        && effective > 0
    {
        return cc_chat_context_clamped_slider_tokens(effective);
    }
    cc_chat_context_clamped_slider_tokens(DEFAULT_AUTO_ROLLOVER_TOKENS)
}

#[uniffi::export]
pub fn cc_chat_context_format_tokens(count: i64) -> String {
    format_tokens(count)
}

fn format_tokens(count: i64) -> String {
    let n = count.max(0);
    if n < 1000 {
        return n.to_string();
    }
    if n < 100_000 {
        let tenths = ((n as f64) / 100.0).round() / 10.0;
        if tenths.fract() == 0.0 {
            return format!("{}k", tenths as i64);
        }
        return format!("{tenths:.1}k");
    }
    let thousands = ((n as f64) / 1000.0).round() as i64;
    if thousands >= 1000 {
        let tenths = ((n as f64) / 100_000.0).round() / 10.0;
        if tenths.fract() == 0.0 {
            return format!("{}M", tenths as i64);
        }
        return format!("{tenths:.1}M");
    }
    format!("{thousands}k")
}

#[uniffi::export]
pub fn cc_chat_context_meter_state(
    context_tokens: Option<i64>,
    effective_limit: Option<i64>,
) -> CcChatContextMeterState {
    let tokens = context_tokens.unwrap_or(0).max(0);
    let limit = effective_limit.unwrap_or(0).max(0);
    if limit <= 0 {
        return CcChatContextMeterState {
            tokens,
            limit: 0,
            ratio: 0.0,
            tone: CcChatContextMeterTone::Neutral,
            label: if tokens > 0 {
                format!("{} tok", format_tokens(tokens))
            } else {
                "Auto-compact off".to_string()
            },
        };
    }
    let ratio = ((tokens as f64) / (limit as f64)).min(1.0);
    let tone = if ratio >= 0.9 {
        CcChatContextMeterTone::Danger
    } else if ratio >= 0.75 {
        CcChatContextMeterTone::Warning
    } else {
        CcChatContextMeterTone::Neutral
    };
    CcChatContextMeterState {
        tokens,
        limit,
        ratio,
        tone,
        label: format!("{} / {}", format_tokens(tokens), format_tokens(limit)),
    }
}

#[uniffi::export]
pub fn cc_chat_context_breakdown(
    context_tokens: Option<i64>,
    messages: Vec<CcChatContextBreakdownMessageInput>,
    has_space: bool,
    has_persona: bool,
    is_temporary: bool,
) -> Vec<CcChatContextBreakdownSlice> {
    let total = context_tokens.unwrap_or(0).max(0);
    if total <= 0 {
        return Vec::new();
    }

    let mut conversation_chars: i64 = 0;
    let mut knowledge_ref_count: i64 = 0;
    let mut attachment_bytes: i64 = 0;
    for msg in messages {
        let stripped = cs_strip_context(msg.body_md);
        conversation_chars += stripped.typed_body.chars().count() as i64;
        knowledge_ref_count += msg.context_ref_count
            + (stripped.knowledge_context_lines.len() as i64)
            + (stripped.custom_app_context_lines.len() as i64);
        for sz in msg.attachment_size_bytes {
            attachment_bytes += sz.max(0);
        }
    }

    let raw_system: i64 = if has_persona { 2_400 } else { 1_600 };
    let raw_memory: i64 = if is_temporary {
        0
    } else if has_persona {
        1_800
    } else {
        1_200
    };
    let raw_space: i64 = (if has_space { 1_200 } else { 0 }) + knowledge_ref_count * 450;
    let raw_conversation: i64 = (conversation_chars / 4).max(0);
    let raw_attachments: i64 = if attachment_bytes > 0 {
        (attachment_bytes / 8).clamp(400, 24_000)
    } else {
        0
    };

    let known_sum = raw_system + raw_memory + raw_space + raw_conversation + raw_attachments;
    let mut buckets: Vec<(CcChatContextBreakdownCategory, i64)> = Vec::new();
    if known_sum <= total {
        let tool_overhead = total - known_sum;
        buckets = vec![
            (CcChatContextBreakdownCategory::SystemPersona, raw_system),
            (CcChatContextBreakdownCategory::Memory, raw_memory),
            (CcChatContextBreakdownCategory::SpaceKnowledge, raw_space),
            (
                CcChatContextBreakdownCategory::AttachmentsTools,
                raw_attachments + tool_overhead,
            ),
            (
                CcChatContextBreakdownCategory::Conversation,
                raw_conversation,
            ),
        ];
    } else {
        let scale = (total as f64) / (known_sum.max(1) as f64);
        let mut assigned: i64 = 0;
        let raw_pairs = [
            (CcChatContextBreakdownCategory::SystemPersona, raw_system),
            (CcChatContextBreakdownCategory::Memory, raw_memory),
            (CcChatContextBreakdownCategory::SpaceKnowledge, raw_space),
            (
                CcChatContextBreakdownCategory::AttachmentsTools,
                raw_attachments,
            ),
            (
                CcChatContextBreakdownCategory::Conversation,
                raw_conversation,
            ),
        ];
        for (idx, (cat, raw_val)) in raw_pairs.iter().enumerate() {
            if *raw_val == 0 {
                continue;
            }
            let val = if idx == raw_pairs.len() - 1 {
                (total - assigned).max(0)
            } else {
                ((*raw_val as f64) * scale).round().max(1.0) as i64
            };
            assigned += val;
            buckets.push((*cat, val));
        }
    }

    let non_zero: Vec<_> = buckets.into_iter().filter(|(_, tok)| *tok > 0).collect();
    let denom = non_zero.iter().map(|(_, t)| *t).sum::<i64>().max(1) as f64;
    non_zero
        .into_iter()
        .map(|(category, tokens)| CcChatContextBreakdownSlice {
            category,
            tokens,
            share: (tokens as f64) / denom,
        })
        .collect()
}

#[uniffi::export]
pub fn cc_chat_reply_folding_line_count(body_md: String) -> i64 {
    if body_md.is_empty() {
        return 0;
    }
    (body_md.chars().filter(|&c| c == '\n').count() + 1) as i64
}

#[uniffi::export]
pub fn cc_chat_reply_folding_is_foldable(body_md: String) -> bool {
    if body_md.chars().count() >= FOLD_CHAR_THRESHOLD {
        return true;
    }
    cc_chat_reply_folding_line_count(body_md) >= (FOLD_LINE_THRESHOLD as i64)
}

#[uniffi::export]
pub fn cc_chat_reply_folding_collapsed_preview(
    body_md: String,
    max_lines: i64,
    max_chars: i64,
) -> String {
    let max_l = max_lines.max(0) as usize;
    let max_c = max_chars.max(1) as usize;
    let normalized = body_md.replace("\r\n", "\n");
    let head = normalized
        .split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(max_l)
        .collect::<Vec<_>>()
        .join("\n");
    if head.chars().count() <= max_c {
        return head;
    }
    let prefix: String = head.chars().take(max_c.saturating_sub(1)).collect();
    format!("{}\u{2026}", prefix.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_tokens_and_meter_state() {
        assert_eq!(cc_chat_context_format_tokens(500), "500");
        assert_eq!(cc_chat_context_format_tokens(12_300), "12.3k");
        assert_eq!(cc_chat_context_format_tokens(160_000), "160k");
        assert_eq!(cc_chat_context_format_tokens(1_000_000), "1M");

        let warn = cc_chat_context_meter_state(Some(120_000), Some(160_000));
        assert_eq!(warn.tone, CcChatContextMeterTone::Warning);
        assert_eq!(warn.label, "120k / 160k");

        let off = cc_chat_context_meter_state(Some(0), Some(0));
        assert_eq!(off.label, "Auto-compact off");
    }

    #[test]
    fn folding_thresholds_and_preview() {
        assert!(!cc_chat_reply_folding_is_foldable("short".into()));
        let many_lines = (0..45)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(cc_chat_reply_folding_is_foldable(many_lines.clone()));
        let preview = cc_chat_reply_folding_collapsed_preview(many_lines, 3, 10);
        assert!(preview.ends_with('\u{2026}'));
    }
}
