//! Translate the shared shell color roles at paint time. GPUI's component
//! theme and window appearance are both confined to the application's UI thread.
use super::*;
use gpui_component::{Theme, ThemeMode};
use std::{cell::RefCell, collections::HashMap};
use vesper_client_shell::settings::palette_tokens::*;

thread_local! {
    static COLORS: RefCell<HashMap<u32,u32>> = RefCell::default();
}
pub(super) fn rgb(key: u32) -> Rgba {
    gpui::rgb(COLORS.with_borrow(|map| map.get(&key).copied().unwrap_or(key)))
}

fn roles(tokens: &HashMap<String, String>) -> HashMap<u32, u32> {
    let mut colors = HashMap::new();
    for (name, keys) in [
        ("bg", &[BG, 0x1e1e1e][..]),
        ("bg-sidebar", &[SIDE, 0x232323]),
        ("bg-panel", &[0x222222, 0x252526]),
        ("surface", &[SURFACE, 0x242426, 0x252527]),
        ("surface-raised", &[0x303033, 0x2b2b2b]),
        ("border", &[BORDER, 0x38383b, 0x464646, 0x151516, 0x303032]),
        ("border-subtle", &[0x303030, style::LINE]),
        ("text", &[TEXT, 0xf2f2f4, 0xe8e8e8, 0xdddde1, 0xe2efff]),
        ("text-secondary", &[MUTED]),
        ("text-tertiary", &[style::SOFT]),
        (
            "accent",
            &[style::BLUE, 0x4197ff, 0x0a84ff, 0x81baff, 0xbadaff],
        ),
        ("hover", &[0x383838, 0x2a2a2c]),
        (
            "selected",
            &[
                style::SELECTED,
                0x0b0b0b,
                0x39393b,
                0x1f3048,
                0x192d46,
                0x213751,
                0x214a74,
                0x344d72,
            ],
        ),
    ] {
        if let Some(color) = tokens
            .get(name)
            .and_then(|v| v.strip_prefix('#'))
            .filter(|v| v.len() == 6)
            .and_then(|v| u32::from_str_radix(v, 16).ok())
        {
            for key in keys {
                colors.insert(*key, color);
            }
        }
    }
    colors
}

impl Workspace {
    pub(super) fn apply_palette(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let value = &self.desktop.preferences["appearance"];
        let pref = sh_set_normalize_appearance_json(value.to_string(), Default::default());
        let mode = match pref.mode.as_str() {
            "light" => ThemeMode::Light,
            "dark" => ThemeMode::Dark,
            _ => w.appearance().into(),
        };
        let tokens = sh_set_palette_resolved_raw_tokens(
            pref.clone(),
            if mode == ThemeMode::Light {
                "light"
            } else {
                "dark"
            }
            .into(),
            None,
        );
        COLORS.with_borrow_mut(|colors| *colors = roles(&tokens));
        let font = px(16. * sh_set_text_size_scale(pref.text_size) as f32);
        self.hub.appearance.reading_scale = pref.content_text_scale as f32;
        Theme::change(mode, Some(w), cx);
        Theme::update(cx, |theme| {
            theme.font_size = font;
            theme.colors.primary = rgb(style::BLUE).into();
            theme.colors.link = theme.colors.primary;
            theme.colors.button_primary = theme.colors.primary;
            theme.colors.background = rgb(BG).into();
            theme.colors.foreground = rgb(TEXT).into();
            theme.colors.border = rgb(BORDER).into();
        });
        w.set_rem_size(font);
    }
}
