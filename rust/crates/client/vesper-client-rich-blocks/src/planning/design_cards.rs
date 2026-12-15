//! What the palette and gauge cards derive from a parsed block: WCAG contrast, hex codes,
//! progress fractions, formatted values and the plain-markdown fallbacks.

use super::estimate_cards::table_cell;
use super::gauge::{RbGauge, RbGaugeFormat, RbGaugeItem};
use super::palette::{RbPalette, RbPaletteColor, RbPalettePair, RbPaletteRgb};
use crate::numbers::{currency, grouped, whole};

// MARK: - palette

const WHITE: RbPaletteRgb = RbPaletteRgb {
    red: 1.0,
    green: 1.0,
    blue: 1.0,
};
const BLACK: RbPaletteRgb = RbPaletteRgb {
    red: 0.0,
    green: 0.0,
    blue: 0.0,
};

/// The WCAG 2.x level a contrast ratio reaches for text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbContrastLevel {
    Aaa,
    Aa,
    AaLarge,
    Fail,
}

#[uniffi::export]
impl RbPaletteRgb {
    /// "#RRGGBB", uppercase.
    pub fn hex(&self) -> String {
        let byte = |c: f64| whole(c.clamp(0.0, 1.0) * 255.0);
        format!(
            "#{:02X}{:02X}{:02X}",
            byte(self.red),
            byte(self.green),
            byte(self.blue)
        )
    }

    /// WCAG 2.x relative luminance.
    pub fn relative_luminance(&self) -> f64 {
        let linear = |c: f64| {
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(self.red) + 0.7152 * linear(self.green) + 0.0722 * linear(self.blue)
    }

    /// The WCAG contrast ratio against another color, 1–21.
    pub fn contrast(&self, other: &RbPaletteRgb) -> f64 {
        let a = self.relative_luminance();
        let b = other.relative_luminance();
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
}

#[uniffi::export]
pub fn rb_contrast_level(ratio: f64) -> RbContrastLevel {
    if ratio >= 7.0 {
        RbContrastLevel::Aaa
    } else if ratio >= 4.5 {
        RbContrastLevel::Aa
    } else if ratio >= 3.0 {
        RbContrastLevel::AaLarge
    } else {
        RbContrastLevel::Fail
    }
}

/// "AAA", "AA", "AA Large", "Fail".
#[uniffi::export]
pub fn rb_contrast_level_label(level: RbContrastLevel) -> String {
    match level {
        RbContrastLevel::Aaa => "AAA",
        RbContrastLevel::Aa => "AA",
        RbContrastLevel::AaLarge => "AA Large",
        RbContrastLevel::Fail => "Fail",
    }
    .into()
}

#[uniffi::export]
pub fn rb_contrast_level_tone(level: RbContrastLevel) -> String {
    match level {
        RbContrastLevel::Aaa | RbContrastLevel::Aa => "positive",
        RbContrastLevel::AaLarge => "warning",
        RbContrastLevel::Fail => "negative",
    }
    .into()
}

/// The ratio as the card shows it: one decimal, rounded down so "4.5" never labels a ratio that
/// misses AA ("21", "4.5", "4.4").
#[uniffi::export]
pub fn rb_format_contrast_ratio(ratio: f64) -> String {
    let floored = (ratio * 10.0).floor() / 10.0;
    if floored == floored.round() {
        whole(floored).to_string()
    } else {
        format!("{floored:.1}")
    }
}

impl RbPaletteColor {
    fn rgb(&self, dark: bool) -> &RbPaletteRgb {
        if dark {
            self.dark.as_ref().unwrap_or(&self.light)
        } else {
            &self.light
        }
    }

    fn display_name(&self) -> String {
        self.name.clone().unwrap_or_else(|| self.light.hex())
    }
}

#[uniffi::export]
impl RbPaletteColor {
    /// The color in a mode: its dark value in dark mode when it has one, else its light one.
    pub fn rgb_in(&self, dark: bool) -> RbPaletteRgb {
        self.rgb(dark).clone()
    }

    /// Its name, else its hex.
    pub fn name_or_hex(&self) -> String {
        self.display_name()
    }

    pub fn contrast_with_white(&self, dark: bool) -> f64 {
        self.rgb(dark).contrast(&WHITE)
    }

    pub fn contrast_with_black(&self, dark: bool) -> f64 {
        self.rgb(dark).contrast(&BLACK)
    }
}

#[uniffi::export]
impl RbPalette {
    /// Whether any color has its own dark value, so the fallback adds the dark columns.
    pub fn has_dark_variants(&self) -> bool {
        self.colors.iter().any(|c| c.dark.is_some())
    }

    /// The contrast of a pair's foreground on its background; 1 when an index is out of range.
    pub fn pair_contrast(&self, pair: &RbPalettePair, dark: bool) -> f64 {
        match (
            self.color_at(pair.foreground),
            self.color_at(pair.background),
        ) {
            (Some(fg), Some(bg)) => fg.rgb(dark).contrast(bg.rgb(dark)),
            _ => 1.0,
        }
    }

    pub fn markdown_fallback(&self) -> String {
        let badge = |ratio: f64| {
            format!(
                "{} {}",
                rb_format_contrast_ratio(ratio),
                rb_contrast_level_label(rb_contrast_level(ratio))
            )
        };
        let show_dark = self.has_dark_variants();
        let mut lines: Vec<String> = Vec::new();
        if let Some(title) = &self.title {
            lines.extend([format!("**{title}**"), String::new()]);
        }
        let mut header = String::from("| Color | Role | Hex | vs white | vs black |");
        let mut rule = String::from("| --- | --- | --- | --- | --- |");
        if show_dark {
            header.push_str(" Dark hex | Dark vs white | Dark vs black |");
            rule.push_str(" --- | --- | --- |");
        }
        lines.extend([header, rule]);
        for color in &self.colors {
            let mut row = format!(
                "| {} | {} | `{}` | {} | {} |",
                table_cell(&color.display_name()),
                table_cell(color.role.as_deref().unwrap_or("")),
                color.light.hex(),
                badge(color.contrast_with_white(false)),
                badge(color.contrast_with_black(false)),
            );
            if show_dark {
                row.push_str(&format!(
                    " `{}` | {} | {} |",
                    color.rgb(true).hex(),
                    badge(color.contrast_with_white(true)),
                    badge(color.contrast_with_black(true)),
                ));
            }
            lines.push(row);
        }
        if !self.pairs.is_empty() {
            lines.extend([String::new(), "**Pairs**".into(), String::new()]);
            for pair in &self.pairs {
                let (Some(fg), Some(bg)) = (
                    self.color_at(pair.foreground),
                    self.color_at(pair.background),
                ) else {
                    continue;
                };
                let mut line = format!(
                    "- {} on {}: {}",
                    fg.display_name(),
                    bg.display_name(),
                    badge(self.pair_contrast(pair, false))
                );
                if show_dark {
                    line.push_str(&format!(
                        " (dark: {})",
                        badge(self.pair_contrast(pair, true))
                    ));
                }
                lines.push(line);
            }
        }
        lines.join("\n")
    }
}

impl RbPalette {
    fn color_at(&self, index: i64) -> Option<&RbPaletteColor> {
        usize::try_from(index).ok().and_then(|i| self.colors.get(i))
    }
}

// MARK: - gauge

#[uniffi::export]
impl RbGaugeItem {
    /// How far it has come toward the target, 0–1. Higher-is-better runs from `start` (0 by
    /// default) up to the target; lower-is-better runs from `start` down to it, and without a
    /// start above the target the best it can say is target ÷ value.
    pub fn fraction(&self) -> f64 {
        let raw = if self.lower_is_better {
            match self.start {
                Some(start) if start > self.target => (start - self.value) / (start - self.target),
                _ if self.value <= self.target => 1.0,
                _ if self.value > 0.0 => self.target / self.value,
                _ => 0.0,
            }
        } else {
            let from = self.start.unwrap_or(0.0);
            let span = self.target - from;
            if span > 0.0 {
                (self.value - from) / span
            } else if self.value >= self.target {
                1.0
            } else {
                0.0
            }
        };
        if raw.is_finite() {
            raw.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// Whether the target is reached.
    pub fn met(&self) -> bool {
        if self.lower_is_better {
            self.value <= self.target
        } else {
            self.value >= self.target
        }
    }

    /// "77% complete".
    pub fn percent_text(&self) -> String {
        format!("{}% complete", whole((self.fraction() * 100.0).floor()))
    }

    /// The ISO code a currency item uses: its unit when that looks like one, else USD.
    pub fn currency_code(&self) -> String {
        match &self.unit {
            Some(unit) if unit.chars().count() == 3 && unit.chars().all(char::is_alphabetic) => {
                unit.to_uppercase()
            }
            _ => "USD".into(),
        }
    }

    /// A value in the item's format and unit.
    pub fn formatted(&self, amount: f64) -> String {
        match self.format {
            RbGaugeFormat::Currency => {
                let is_whole = |v: f64| v.round() == v;
                let all_whole = is_whole(self.value)
                    && is_whole(self.target)
                    && self.start.is_none_or(is_whole);
                currency(amount, &self.currency_code(), if all_whole { 0 } else { 2 })
            }
            RbGaugeFormat::Percent => format!("{}%", grouped(amount, 2)),
            RbGaugeFormat::Number => {
                let number = grouped(amount, 2);
                match &self.unit {
                    None => number,
                    Some(unit) if unit == "%" => format!("{number}%"),
                    Some(unit) => format!("{number} {unit}"),
                }
            }
        }
    }

    /// "$18,500 / $24,000" going up, "18.5% → 15%" going down.
    pub fn progress_text(&self) -> String {
        let (value, target) = (self.formatted(self.value), self.formatted(self.target));
        if self.lower_is_better {
            format!("{value} → {target}")
        } else {
            format!("{value} / {target}")
        }
    }
}

#[uniffi::export]
impl RbGauge {
    pub fn markdown_fallback(&self) -> String {
        let mut lines: Vec<String> = Vec::new();
        if let Some(title) = &self.title {
            lines.extend([format!("**{title}**"), String::new()]);
        }
        for item in &self.items {
            let mut line = format!(
                "- {}**{}**: {} ({})",
                if item.met() { "✓ " } else { "" },
                item.label,
                item.progress_text(),
                item.percent_text()
            );
            if let Some(note) = &item.note {
                line.push_str(&format!(" — {note}"));
            }
            lines.push(line);
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::super::{parse_rb_gauge, parse_rb_palette};
    use super::*;

    #[test]
    fn contrast_matches_wcag() {
        assert_eq!(WHITE.hex(), "#FFFFFF");
        assert!((BLACK.contrast(&WHITE) - 21.0).abs() < 1e-9);
        assert_eq!(rb_format_contrast_ratio(21.0), "21");
        assert_eq!(rb_format_contrast_ratio(4.49), "4.4");
        assert_eq!(rb_contrast_level(4.5), RbContrastLevel::Aa);
        assert_eq!(rb_contrast_level(2.9), RbContrastLevel::Fail);
        assert_eq!(
            rb_contrast_level_label(RbContrastLevel::AaLarge),
            "AA Large"
        );
    }

    #[test]
    fn palette_fallback_lists_colors_and_pairs() {
        let spec = parse_rb_palette(
            r##"{"title":"Brand","colors":[{"name":"Ink","hex":"#000000"},{"name":"Paper","hex":"#FFFFFF"}],"pairs":[{"fg":"Ink","bg":"Paper"}]}"##
                .into(),
        )
        .unwrap();
        let text = spec.markdown_fallback();
        assert!(text.contains("`#000000`"), "{text}");
        assert!(text.ends_with("- Ink on Paper: 21 AAA"), "{text}");
    }

    #[test]
    fn gauge_progress_both_directions() {
        let spec = parse_rb_gauge(
            r#"{"title":"Goals","items":[{"label":"Savings","value":18500,"target":24000,"format":"currency"},{"label":"Churn","value":18.5,"start":25,"target":15,"unit":"%","lowerIsBetter":true}]}"#
                .into(),
        )
        .unwrap();
        let up = &spec.items[0];
        assert_eq!(up.progress_text(), "$18,500 / $24,000");
        assert_eq!(up.percent_text(), "77% complete");
        let down = &spec.items[1];
        assert_eq!(down.progress_text(), "18.5% → 15%");
        assert!(!down.met());
        assert!(
            spec.markdown_fallback()
                .starts_with("**Goals**\n\n- **Savings**")
        );
    }
}
