//! Atelier 24-bit truecolor design tokens for `vesper-tui`.
//!
//! Surfaces rely on subtle tonal layering and hairline separators rather than heavy ASCII borders.

use ratatui::style::{Color, Modifier, Style};

// Layered surfaces
pub const BG_CANVAS: Color = Color::Rgb(17, 18, 22);
pub const BG_SIDEBAR: Color = Color::Rgb(21, 23, 31);
pub const BG_ELEVATED: Color = Color::Rgb(24, 27, 37);
pub const BG_ROW_ACTIVE: Color = Color::Rgb(32, 35, 50);
pub const BG_ROW_HOVER: Color = Color::Rgb(27, 30, 42);
pub const BG_PILL: Color = Color::Rgb(33, 37, 52);
pub const BG_PILL_HOVER: Color = Color::Rgb(42, 47, 66);
pub const BG_PILL_ACCENT: Color = Color::Rgb(36, 32, 60);
pub const BG_ACTIVITY: Color = Color::Rgb(22, 25, 35);
pub const BG_CODE: Color = Color::Rgb(21, 23, 32);
pub const BG_CODE_HEADER: Color = Color::Rgb(27, 30, 42);
pub const BG_DIFF_ADD: Color = Color::Rgb(19, 41, 32);
pub const BG_DIFF_DEL: Color = Color::Rgb(42, 23, 29);
pub const BG_APPROVAL: Color = Color::Rgb(29, 26, 43);
pub const BG_APPROVAL_SIDEBAR: Color = Color::Rgb(33, 28, 22);
pub const BG_KEYBAR: Color = Color::Rgb(20, 22, 30);
pub const BG_KEYCAP: Color = Color::Rgb(36, 40, 56);
pub const BG_MODAL: Color = Color::Rgb(24, 28, 42);

// Accents & semantic colors
pub const ACCENT: Color = Color::Rgb(139, 124, 255);
pub const ACCENT_BRIGHT: Color = Color::Rgb(167, 139, 250);
pub const ACCENT_SOFT: Color = Color::Rgb(221, 214, 254);
pub const ACCENT_SOLID: Color = Color::Rgb(109, 92, 231);

pub const USER_GREEN: Color = Color::Rgb(52, 211, 153);
pub const SUCCESS: Color = Color::Rgb(74, 222, 128);
pub const SUCCESS_SOFT: Color = Color::Rgb(134, 239, 172);
pub const SUCCESS_BG: Color = Color::Rgb(22, 101, 52);

pub const AMBER: Color = Color::Rgb(251, 191, 36);
pub const AMBER_DARK: Color = Color::Rgb(217, 119, 6);
pub const AMBER_BG: Color = Color::Rgb(59, 43, 20);

pub const DANGER: Color = Color::Rgb(248, 113, 113);
pub const DANGER_SOFT: Color = Color::Rgb(252, 165, 165);
pub const DANGER_BG: Color = Color::Rgb(43, 25, 32);

pub const SKY: Color = Color::Rgb(125, 211, 252);
pub const SKY_BG: Color = Color::Rgb(24, 34, 48);

pub const REPO_GREEN: Color = Color::Rgb(110, 231, 183);
pub const REPO_BG: Color = Color::Rgb(22, 36, 31);

// Ink hierarchy & hairlines
pub const INK_PRIMARY: Color = Color::Rgb(248, 250, 252);
pub const INK_BODY: Color = Color::Rgb(226, 232, 240);
pub const INK_SECONDARY: Color = Color::Rgb(148, 163, 184);
pub const INK_MUTED: Color = Color::Rgb(100, 116, 139);
pub const BORDER_HAIRLINE: Color = Color::Rgb(35, 38, 51);
pub const BORDER_SUBTLE: Color = Color::Rgb(45, 50, 68);
pub const BORDER_FOCUS: Color = Color::Rgb(124, 108, 240);
pub const SCROLL_TRACK: Color = Color::Rgb(27, 30, 40);
pub const SCROLL_THUMB: Color = Color::Rgb(61, 67, 89);

pub fn canvas_style() -> Style {
    Style::default().bg(BG_CANVAS).fg(INK_BODY)
}

pub fn sidebar_style() -> Style {
    Style::default().bg(BG_SIDEBAR).fg(INK_BODY)
}

pub fn elevated_style() -> Style {
    Style::default().bg(BG_ELEVATED).fg(INK_BODY)
}

pub fn pill_style(bg: Color, fg: Color, hovered: bool) -> Style {
    let style = Style::default()
        .bg(if hovered { BG_PILL_HOVER } else { bg })
        .fg(fg);
    if hovered {
        style.add_modifier(Modifier::BOLD)
    } else {
        style
    }
}

pub fn keycap_style(fg: Color, hovered: bool) -> Style {
    Style::default()
        .bg(if hovered { BG_PILL_ACCENT } else { BG_KEYCAP })
        .fg(fg)
        .add_modifier(Modifier::BOLD)
}
