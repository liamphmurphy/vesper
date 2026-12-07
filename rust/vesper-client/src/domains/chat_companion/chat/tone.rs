//! Chat card tone parsing, palette token mapping, and WCAG 4.5:1 readable text hex solver
//! (`ChatTone.swift`).

use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatTone {
    Positive,
    Warning,
    Negative,
    Accent,
    Neutral,
}

const PILL_TINT: f64 = 0.2;

#[uniffi::export]
pub fn cc_chat_tone_parse(name: Option<String>) -> CcChatTone {
    let Some(raw) = name else {
        return CcChatTone::Neutral;
    };
    match raw.to_ascii_lowercase().as_str() {
        "positive" | "success" | "done" | "ok" | "green" => CcChatTone::Positive,
        "warning" | "progress" | "amber" | "yellow" | "caution" => CcChatTone::Warning,
        "negative" | "danger" | "error" | "blocked" | "failed" | "red" => CcChatTone::Negative,
        "accent" | "info" | "blue" => CcChatTone::Accent,
        _ => CcChatTone::Neutral,
    }
}

#[uniffi::export]
pub fn cc_chat_tone_token(tone: CcChatTone) -> String {
    match tone {
        CcChatTone::Positive => "state-done",
        CcChatTone::Warning => "state-progress",
        CcChatTone::Negative => "pill-blocked-fg",
        CcChatTone::Accent => "accent",
        CcChatTone::Neutral => "text-secondary",
    }
    .to_string()
}

#[uniffi::export]
pub fn cc_chat_tone_text_hex(
    tone: CcChatTone,
    is_dark: bool,
    theme_colors: HashMap<String, String>,
) -> Option<String> {
    let token = cc_chat_tone_token(tone);
    let fill = theme_colors.get(&token)?;
    if !is_hex(fill) {
        return None;
    }
    let ground = [
        theme_colors.get("surface-sunken"),
        theme_colors.get("surface"),
    ]
    .into_iter()
    .flatten()
    .find(|v| is_hex(v))
    .map(|v| v.as_str())
    .unwrap_or(if is_dark { "#000000" } else { "#ffffff" });

    let fill_rgb = &fill[..7];
    let ground_rgb = &ground[..7];
    Some(readable_hex(fill_rgb, ground_rgb))
}

#[uniffi::export]
pub fn cc_chat_tone_readable(fill: String, ground: String) -> String {
    readable_hex(&fill, &ground)
}

fn is_hex(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.first() != Some(&b'#') || (bytes.len() != 7 && bytes.len() != 9) {
        return false;
    }
    bytes[1..].iter().all(|b| b.is_ascii_hexdigit())
}

fn parse_rgb(hex: &str) -> (u8, u8, u8) {
    let s = hex.strip_prefix('#').unwrap_or(hex);
    if s.len() < 6 {
        return (0, 0, 0);
    }
    let r = u8::from_str_radix(&s[0..2], 16).unwrap_or(0);
    let g = u8::from_str_radix(&s[2..4], 16).unwrap_or(0);
    let b = u8::from_str_radix(&s[4..6], 16).unwrap_or(0);
    (r, g, b)
}

fn mix_hex(a: &str, b: &str, weight: f64) -> String {
    let (ar, ag, ab) = parse_rgb(a);
    let (br, bg, bb) = parse_rgb(b);
    let ch = |x: u8, y: u8| -> u8 {
        let v = (f64::from(x) * (1.0 - weight) + f64::from(y) * weight + 0.5).floor();
        v.clamp(0.0, 255.0) as u8
    };
    format!("#{:02x}{:02x}{:02x}", ch(ar, br), ch(ag, bg), ch(ab, bb))
}

fn luminance(hex: &str) -> f64 {
    let (r, g, b) = parse_rgb(hex);
    let comp = |c: u8| -> f64 {
        let n = f64::from(c) / 255.0;
        if n <= 0.04045 {
            n / 12.92
        } else {
            ((n + 0.055) / 1.055).powf(2.4)
        }
    };
    comp(r) * 0.2126 + comp(g) * 0.7152 + comp(b) * 0.0722
}

fn contrast(a: &str, b: &str) -> f64 {
    let x = luminance(a);
    let y = luminance(b);
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

fn readable_hex(fill: &str, ground: &str) -> String {
    let target = if contrast("#ffffff", ground) > contrast("#000000", ground) {
        "#ffffff"
    } else {
        "#000000"
    };
    for step in 0..=100 {
        let candidate = mix_hex(fill, target, f64::from(step) / 100.0);
        let pill = mix_hex(ground, &candidate, PILL_TINT);
        if contrast(&candidate, ground) >= 4.5 && contrast(&candidate, &pill) >= 4.5 {
            return candidate;
        }
    }
    target.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tone_names_case_insensitively() {
        assert_eq!(
            cc_chat_tone_parse(Some("Success".into())),
            CcChatTone::Positive
        );
        assert_eq!(
            cc_chat_tone_parse(Some("green".into())),
            CcChatTone::Positive
        );
        assert_eq!(
            cc_chat_tone_parse(Some("amber".into())),
            CcChatTone::Warning
        );
        assert_eq!(
            cc_chat_tone_parse(Some("caution".into())),
            CcChatTone::Warning
        );
        assert_eq!(
            cc_chat_tone_parse(Some("failed".into())),
            CcChatTone::Negative
        );
        assert_eq!(cc_chat_tone_parse(Some("info".into())), CcChatTone::Accent);
        assert_eq!(cc_chat_tone_parse(None), CcChatTone::Neutral);
        assert_eq!(cc_chat_tone_parse(Some("teal".into())), CcChatTone::Neutral);
    }

    #[test]
    fn darkens_light_amber_until_both_card_and_pill_hit_4_5() {
        let mut colors = HashMap::new();
        colors.insert("state-progress".into(), "#d99b26".into());
        colors.insert("surface-sunken".into(), "#f4f1ec".into());
        let text = cc_chat_tone_text_hex(CcChatTone::Warning, false, colors).unwrap();
        let pill = mix_hex("#f4f1ec", &text, PILL_TINT);
        assert!(contrast(&text, "#f4f1ec") >= 4.5);
        assert!(contrast(&text, &pill) >= 4.5);
        assert!(luminance(&text) < luminance("#d99b26"));
    }

    #[test]
    fn returns_none_when_token_missing() {
        assert_eq!(
            cc_chat_tone_text_hex(CcChatTone::Warning, false, HashMap::new()),
            None
        );
    }
}
