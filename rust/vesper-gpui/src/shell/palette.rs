//! One palette for native drawing, component controls, and generated illustrations.
//! GPUI paints on the UI thread. Resolve preferences once per change, never per row.
use super::style::*;
use super::*;
use gpui_component::{Theme, ThemeMode};
use std::{cell::RefCell, collections::HashMap};
use vesper_client_shell::settings::palette_tokens::*;

type Tokens = HashMap<String, String>;

// The dark role keys are also the fallback colors before a window is attached.
const ROLES: &[(u32, &str, u32)] = &[
    (BG, "bg", 0xfbfaff),
    (SIDE, "bg-sidebar", 0xf0eff7),
    (CHROME, "bg-panel", 0xf5f4fa),
    (SURFACE, "surface", 0xffffff),
    (RAISED, "surface-raised", 0xf0eff8),
    (SUNKEN, "surface-sunken", 0xf6f5fa),
    (BORDER, "border", 0xdedde9),
    (LINE, "border-subtle", 0xe6e5ee),
    (HOVER, "hover", 0xeae9f3),
    (SELECTED, "selected", 0xe8e3ff),
    (TEXT, "text", 0x212035),
    (MUTED, "text-secondary", 0x605e76),
    (SOFT, "text-tertiary", 0x67667d),
    (BLUE, "accent", 0x6041c6),
    (GREEN, "state-done", 0x007962),
    (ORANGE, "state-human", 0x995011),
    (RED, "state-blocked", 0xb63042),
    (VIOLET, "brand-violet", 0x7044b8),
    (PINK, "viz-7", 0xaf3b6a),
];
pub(super) const SERIES: [u32; 8] = [
    0x1000001, 0x1000002, 0x1000003, 0x1000004, 0x1000005, 0x1000006, 0x1000007, 0x1000008,
];

fn hex(c: u32) -> String {
    format!("#{c:06x}")
}
fn parse(s: &str) -> Option<u32> {
    u32::from_str_radix(s.strip_prefix('#')?.get(..6)?, 16).ok()
}
fn mix(a: u32, b: u32, weight: f64) -> u32 {
    parse(&sh_set_palette_mix(hex(a), hex(b), weight)).unwrap_or(a)
}

// Dusk's approved values live in the shared table so every client paints the
// same palette; ROLES only names them and supplies the pre-window fallbacks.
pub(super) fn tokens(pref: &ShSetAppearancePreference, dark: bool) -> Tokens {
    sh_set_palette_resolved_raw_tokens(
        pref.clone(),
        if dark { "dark" } else { "light" }.into(),
        None,
    )
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ShellAtmosphere {
    pub(super) grad_start: u32,
    pub(super) grad_end: u32,
    pub(super) frame_text: u32,
    pub(super) frame_secondary: u32,
    pub(super) frame_tertiary: u32,
    pub(super) jewel_start: u32,
    pub(super) jewel_end: u32,
    pub(super) dark: bool,
    pub(super) flat: bool,
}

impl ShellAtmosphere {
    pub(super) fn background(&self) -> Background {
        if self.flat {
            gpui::rgb(self.grad_start).into()
        } else {
            linear_gradient(
                115.,
                linear_color_stop(gpui::rgb(self.grad_start), 0.),
                linear_color_stop(gpui::rgb(self.grad_end), 1.),
            )
        }
    }

    pub(super) fn jewel(&self) -> Background {
        if self.flat {
            gpui::rgb(self.jewel_start).into()
        } else {
            linear_gradient(
                135.,
                linear_color_stop(gpui::rgb(self.jewel_start), 0.),
                linear_color_stop(gpui::rgb(self.jewel_end), 1.),
            )
        }
    }

    pub(super) fn sheet_rim(&self) -> Rgba {
        if self.dark {
            gpui::rgb(0xffffff).opacity(0.09)
        } else {
            gpui::rgb(0x000000).opacity(0.07)
        }
    }

    pub(super) fn frosted_bg(&self) -> Rgba {
        if self.dark {
            gpui::rgb(0xffffff).opacity(0.11)
        } else {
            gpui::rgb(0x000000).opacity(0.06)
        }
    }

    pub(super) fn frosted_pill(&self) -> Rgba {
        if self.dark {
            gpui::rgb(0xffffff).opacity(0.08)
        } else {
            gpui::rgb(0xffffff).opacity(0.72)
        }
    }

    pub(super) fn frosted_border(&self) -> Rgba {
        if self.dark {
            gpui::rgb(0xffffff).opacity(0.12)
        } else {
            gpui::rgb(0x000000).opacity(0.08)
        }
    }

    pub(super) fn frosted_divider(&self) -> Rgba {
        if self.dark {
            gpui::rgb(0xffffff).opacity(0.08)
        } else {
            gpui::rgb(0x000000).opacity(0.07)
        }
    }
}

struct Palette {
    colors: HashMap<u32, u32>,
    palette_id: String,
    dark: bool,
    revision: u64,
}
impl Palette {
    fn new(t: Tokens, palette_id: String, dark: bool, revision: u64) -> Self {
        let mut colors = HashMap::new();
        let get = |name: &str, fallback| t.get(name).and_then(|s| parse(s)).unwrap_or(fallback);
        let backgrounds = [
            hex(get("bg", BG)),
            hex(get("surface", SURFACE)),
            hex(get("bg-sidebar", SIDE)),
        ];
        for &(key, name, light) in ROLES {
            let mut color = get(name, if dark { key } else { light });
            if matches!(
                key,
                TEXT | MUTED | SOFT | BLUE | GREEN | ORANGE | RED | VIOLET | PINK
            ) {
                color = parse(&sh_set_palette_readable(
                    hex(color),
                    backgrounds.to_vec(),
                    4.5,
                ))
                .unwrap_or(color);
            }
            colors.insert(key, color);
        }
        for (i, key) in SERIES.iter().enumerate() {
            let c = get(&format!("viz-{}", i + 1), colors[&BLUE]);
            colors.insert(
                *key,
                parse(&sh_set_palette_readable(hex(c), backgrounds.to_vec(), 3.)).unwrap_or(c),
            );
        }
        for (key, ink) in [(POSITIVE, GREEN), (NEGATIVE, RED), (CAUTION, ORANGE)] {
            colors.insert(key, mix(colors[&SURFACE], colors[&ink], 0.12));
        }
        Self {
            colors,
            palette_id,
            dark,
            revision,
        }
    }
}
fn default_pref() -> ShSetAppearancePreference {
    ShSetAppearancePreference {
        palette: "evening-star".into(),
        ..Default::default()
    }
}
thread_local! {
    static CURRENT:RefCell<Palette>=RefCell::new(Palette::new(tokens(&default_pref(),true),"evening-star".into(),true,0));
}
pub(super) fn dark() -> bool {
    CURRENT.with_borrow(|p| p.dark)
}
pub(super) fn revision() -> u64 {
    CURRENT.with_borrow(|p| p.revision)
}
pub(super) fn raw(key: u32) -> u32 {
    CURRENT.with_borrow(|p| p.colors.get(&key).copied().unwrap_or(key))
}
pub(super) fn atmosphere(high_contrast: bool) -> ShellAtmosphere {
    CURRENT.with_borrow(|p| {
        let dark = p.dark;
        let id = p.palette_id.as_str();
        let flat = high_contrast || matches!(id, "graphite" | "high-contrast");
        if flat {
            let bg = p.colors.get(&SIDE).copied().unwrap_or(SIDE);
            let accent = p.colors.get(&BLUE).copied().unwrap_or(BLUE);
            return ShellAtmosphere {
                grad_start: bg,
                grad_end: bg,
                frame_text: p.colors.get(&TEXT).copied().unwrap_or(TEXT),
                frame_secondary: p.colors.get(&MUTED).copied().unwrap_or(MUTED),
                frame_tertiary: p.colors.get(&SOFT).copied().unwrap_or(SOFT),
                jewel_start: accent,
                jewel_end: accent,
                dark,
                flat: true,
            };
        }
        match (id, dark) {
            ("evening-star", true) => ShellAtmosphere {
                grad_start: 0x1a2038,
                grad_end: 0x1a3136,
                frame_text: 0xf5f8fc,
                frame_secondary: 0xcbd3e2,
                frame_tertiary: 0x97a3b8,
                jewel_start: 0x8d9bff,
                jewel_end: 0x6cc7db,
                dark: true,
                flat: false,
            },
            ("evening-star", false) => ShellAtmosphere {
                grad_start: 0xe4ebf7,
                grad_end: 0xebf3f2,
                frame_text: 0x16161a,
                frame_secondary: 0x454c5a,
                frame_tertiary: 0x525a69,
                jewel_start: 0x4b5ce7,
                jewel_end: 0x2a8fb0,
                dark: false,
                flat: false,
            },
            ("solstice", true) => ShellAtmosphere {
                grad_start: 0x1a2034,
                grad_end: 0x302820,
                frame_text: 0xf5f7fc,
                frame_secondary: 0xd0d0db,
                frame_tertiary: 0x9b9ba8,
                jewel_start: 0xe5be78,
                jewel_end: 0xd89a5c,
                dark: true,
                flat: false,
            },
            ("solstice", false) => ShellAtmosphere {
                grad_start: 0xeaecf5,
                grad_end: 0xf5efe6,
                frame_text: 0x16161a,
                frame_secondary: 0x484854,
                frame_tertiary: 0x555563,
                jewel_start: 0x9a6510,
                jewel_end: 0xb67a22,
                dark: false,
                flat: false,
            },
            ("twilight", true) => ShellAtmosphere {
                grad_start: 0x231b35,
                grad_end: 0x352224,
                frame_text: 0xf7f5fc,
                frame_secondary: 0xd0cadb,
                frame_tertiary: 0xa49cb4,
                jewel_start: 0xa594fc,
                jewel_end: 0xd28fd6,
                dark: true,
                flat: false,
            },
            ("twilight", false) => ShellAtmosphere {
                grad_start: 0xebe7f5,
                grad_end: 0xf5ece8,
                frame_text: 0x16161a,
                frame_secondary: 0x484854,
                frame_tertiary: 0x555563,
                jewel_start: 0x5b46e5,
                jewel_end: 0x9448b8,
                dark: false,
                flat: false,
            },
            _ => {
                let start = p.colors.get(&SIDE).copied().unwrap_or(SIDE);
                let end = p.colors.get(&CHROME).copied().unwrap_or(start);
                let accent = p.colors.get(&BLUE).copied().unwrap_or(BLUE);
                ShellAtmosphere {
                    grad_start: start,
                    grad_end: end,
                    frame_text: p.colors.get(&TEXT).copied().unwrap_or(TEXT),
                    frame_secondary: p.colors.get(&MUTED).copied().unwrap_or(MUTED),
                    frame_tertiary: p.colors.get(&SOFT).copied().unwrap_or(SOFT),
                    jewel_start: accent,
                    jewel_end: accent,
                    dark,
                    flat: start == end,
                }
            }
        }
    })
}
/// The shared palette token a role resolves from.
#[cfg(test)]
pub(super) fn role_token(key: u32) -> Option<&'static str> {
    ROLES.iter().find(|r| r.0 == key).map(|r| r.1)
}
pub(super) fn rgb(key: u32) -> Rgba {
    gpui::rgb(raw(key))
}

/// Pick the higher WCAG contrast for text on an opaque sRGB fill.
/// Call with a resolved color, including literal user-supplied avatar colors.
pub(super) fn foreground(fill: u32) -> u32 {
    if sh_set_palette_luminance(hex(fill)) > 0.179 {
        0x000000
    } else {
        0xffffff
    }
}

fn controls(cx: &mut App) {
    Theme::update(cx, |theme| {
        let c = &mut theme.colors;
        macro_rules! paint{($role:expr, $($field:ident),+)=>{{let value:Hsla=rgb($role).into();$(c.$field=value;)+}}}
        paint!(BG, background, list, tab_bar);
        paint!(CHROME, title_bar, status_bar, tab);
        paint!(SIDE, sidebar);
        paint!(SURFACE, table, group_box, popover, accordion, tab_active);
        paint!(SUNKEN, table_even, list_even, muted);
        paint!(
            RAISED,
            table_head,
            table_foot,
            list_head,
            button,
            secondary,
            button_secondary,
            skeleton
        );
        paint!(
            BORDER,
            border,
            input,
            sidebar_border,
            title_bar_border,
            status_bar_border,
            window_border,
            chart_grid
        );
        paint!(LINE, table_row_border);
        paint!(
            HOVER,
            table_hover,
            list_hover,
            button_hover,
            secondary_hover,
            button_secondary_hover
        );
        paint!(
            SELECTED,
            list_active,
            table_active,
            accent,
            sidebar_accent,
            button_active,
            secondary_active,
            button_secondary_active
        );
        paint!(
            TEXT,
            foreground,
            button_foreground,
            table_head_foreground,
            table_foot_foreground,
            group_box_foreground,
            popover_foreground,
            secondary_foreground,
            button_secondary_foreground,
            tab_active_foreground,
            accent_foreground,
            sidebar_accent_foreground
        );
        paint!(MUTED, muted_foreground, tab_foreground, sidebar_foreground);
        paint!(
            BLUE,
            primary,
            button_primary,
            sidebar_primary,
            link,
            link_hover,
            link_active,
            caret,
            ring,
            progress_bar,
            drag_border,
            list_active_border,
            table_active_border,
            list_highlight_foreground
        );
        paint!(GREEN, success, chart_bullish);
        paint!(RED, danger, chart_bearish);
        paint!(ORANGE, warning);
        [c.chart_1, c.chart_2, c.chart_3, c.chart_4, c.chart_5] =
            std::array::from_fn(|i| rgb(SERIES[i]).into());
        c.selection = rgb(BLUE).opacity(0.27).into();
        c.drop_target = rgb(BLUE).opacity(0.17).into();
        let ink = foreground(raw(BLUE));
        c.primary_foreground = gpui::rgb(ink).into();
        c.button_primary_foreground = c.primary_foreground;
        c.sidebar_primary_foreground = c.primary_foreground;
        c.primary_hover = gpui::rgb(mix(raw(BLUE), ink ^ 0xffffff, 0.1)).into();
        c.primary_active = gpui::rgb(mix(raw(BLUE), ink ^ 0xffffff, 0.2)).into();
        c.button_primary_hover = c.primary_hover;
        c.button_primary_active = c.primary_active;
    });
}
pub(crate) fn init_theme(cx: &mut App) {
    let mode = ThemeMode::Dark;
    #[cfg(feature = "snapshots")]
    let mode = if std::env::var_os("VESPER_GPUI_LIGHT").is_some() {
        ThemeMode::Light
    } else {
        mode
    };
    CURRENT.with_borrow_mut(|p| {
        let def = default_pref();
        *p = Palette::new(
            tokens(&def, mode == ThemeMode::Dark),
            def.palette,
            mode == ThemeMode::Dark,
            0,
        )
    });
    Theme::change(mode, None, cx);
    controls(cx);
}
impl Workspace {
    pub(super) fn appearance_preference(&self) -> ShSetAppearancePreference {
        let value = if self.desktop.preferences.is_object() {
            &self.desktop.preferences["appearance"]
        } else {
            &self.desktop.local_appearance
        };
        sh_set_normalize_appearance_json(
            value.to_string(),
            if host::managed() {
                Default::default()
            } else {
                default_pref()
            },
        )
    }
    pub(super) fn change_appearance(
        &mut self,
        patch: Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if host::managed() {
            self.preferences_request(serde_json::json!({"patch":patch}), cx);
            return;
        }
        if let Some(change) = patch["appearance"].as_object() {
            let apply_to = |target: &mut Value| {
                if !target.is_object() {
                    *target = serde_json::json!({});
                }
                for (key, v) in change {
                    if key == "custom"
                        && let Some(custom_patch) = v.as_object()
                    {
                        if !target["custom"].is_object() {
                            target["custom"] = serde_json::json!({});
                        }
                        for (ck, cv) in custom_patch {
                            target["custom"][ck] = cv.clone();
                        }
                    } else {
                        target[key] = v.clone();
                    }
                }
            };
            apply_to(&mut self.desktop.local_appearance);
            if self.desktop.preferences.is_object() {
                apply_to(&mut self.desktop.preferences["appearance"]);
            }
            self.apply_palette(w, cx);
            for doc in &self.pages {
                doc.scroll.invalidate();
            }
            cx.notify();
        }
    }
    pub(super) fn apply_palette(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let pref = self.appearance_preference();
        if self.desktop.local_appearance["chatAvatarSize"].is_string() && !host::managed() {
            self.hub.appearance.avatar = match pref.chat_avatar_size.as_str() {
                "small" => 1,
                "large" => 2,
                _ => 0,
            };
        }
        let mode = match pref.mode.as_str() {
            "light" => ThemeMode::Light,
            "dark" => ThemeMode::Dark,
            _ => w.appearance().into(),
        };
        let dark = mode == ThemeMode::Dark;
        let palette_id = if pref.palette == "custom" {
            pref.custom.base.clone()
        } else {
            pref.palette.clone()
        };
        let next = Palette::new(
            tokens(&pref, dark),
            palette_id,
            dark,
            revision().wrapping_add(1),
        );
        CURRENT.with_borrow_mut(|p| *p = next);
        let font = px(16. * sh_set_text_size_scale(pref.text_size) as f32);
        self.hub.appearance.reading_scale = pref.content_text_scale as f32;
        Theme::change(mode, Some(w), cx);
        controls(cx);
        Theme::update(cx, |t| t.font_size = font);
        w.set_rem_size(font);
        terminal::Terminal::sync_window_appearance(&self.terminal, mode, font, cx);
        self.update_link_brackets(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dusk_pref() -> ShSetAppearancePreference {
        ShSetAppearancePreference {
            palette: "dusk".into(),
            ..Default::default()
        }
    }

    // Keep the offline guide tied to the same inputs and paint-time
    // adjustments as a window, including inherited series and mixed tints.
    #[test]
    fn desktop_guidelines_match_dusk() {
        let mode = |dark| {
            let tokens = tokens(&dusk_pref(), dark);
            let colors = Palette::new(tokens.clone(), "dusk".into(), dark, 1).colors;
            let mut values = serde_json::Map::new();
            let mut add = |name: &str, key| {
                let painted = hex(colors[&key]);
                let raw = tokens.get(name).unwrap_or(&painted).to_lowercase();
                values.insert(name.to_string(), serde_json::json!([raw, painted]));
            };
            for &(key, name, _) in ROLES {
                add(name, key);
            }
            for (i, key) in SERIES.iter().enumerate() {
                add(&format!("viz-{}", i + 1), *key);
            }
            for (name, key) in [
                ("positive", POSITIVE),
                ("negative", NEGATIVE),
                ("caution", CAUTION),
            ] {
                add(name, key);
            }
            values
        };
        let expected = serde_json::json!({"dark":mode(true), "light":mode(false)});
        let html = guidelines::HTML;
        let (_, data) = html
            .split_once(r#"<script type="application/json" id="dusk">"#)
            .unwrap();
        let (json, _) = data.split_once("</script>").unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(json).unwrap(),
            expected,
            "Update the guide's Dusk data to {expected}"
        );
    }

    // The desktop once overrode Dusk locally while iOS read the shared table,
    // so the two apps drifted apart. The shared table must stay the source.
    #[test]
    fn shared_dusk_table_is_the_desktop_palette() {
        for dark in [true, false] {
            let t = tokens(&dusk_pref(), dark);
            for &(key, name, light) in ROLES {
                let want = hex(if dark { key } else { light });
                assert_eq!(t[name].to_lowercase(), want, "{name} dark={dark}");
            }
            for (slot, role) in [
                ("viz-1", "accent"),
                ("viz-2", "state-done"),
                ("viz-3", "state-human"),
                ("viz-4", "brand-violet"),
                ("viz-5", "state-blocked"),
            ] {
                assert_eq!(t[slot], t[role], "{slot} dark={dark}");
            }
        }
    }

    #[test]
    fn evening_star_default_and_shell_atmospheres() {
        assert_eq!(default_pref().palette, "evening-star");
        for id in ["evening-star", "solstice", "twilight", "graphite"] {
            let pref = ShSetAppearancePreference {
                palette: id.into(),
                ..Default::default()
            };
            for dark in [true, false] {
                CURRENT.with_borrow_mut(|p| {
                    *p = Palette::new(tokens(&pref, dark), id.into(), dark, 1);
                });
                let normal = atmosphere(false);
                assert_eq!(normal.flat, id == "graphite");
                let hc = atmosphere(true);
                assert!(hc.flat, "{id} should flatten under High Contrast");
                for bg in [normal.grad_start, normal.grad_end] {
                    for fg in [
                        normal.frame_text,
                        normal.frame_secondary,
                        normal.frame_tertiary,
                    ] {
                        assert!(
                            sh_set_palette_contrast(hex(fg), hex(bg)) >= 4.5,
                            "{id} dark={dark} frame #{fg:06x} on #{bg:06x}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn colored_labels_keep_contrast_on_saturated_and_neutral_fills() {
        for fill in [
            0xff0000, 0x0000ff, 0x00ff00, 0xff4790, 0xffffff, 0x000000, 0x757575, 0x767676,
        ] {
            assert!(sh_set_palette_contrast(hex(fill), hex(foreground(fill))) >= 4.5);
        }
    }

    #[test]
    fn every_built_in_palette_has_readable_type_and_plots() {
        let presets = sh_set_palette_presets();
        assert!(presets.iter().any(|p| p.id == "dusk"));
        assert!(presets.iter().any(|p| p.id == "evening-star"));
        for preset in presets {
            let pref = ShSetAppearancePreference {
                palette: preset.id.clone(),
                ..Default::default()
            };
            for dark in [true, false] {
                let colors = Palette::new(tokens(&pref, dark), preset.id.clone(), dark, 1).colors;
                for bg in [BG, SIDE, SURFACE] {
                    for role in [TEXT, MUTED, SOFT, BLUE, GREEN, RED, ORANGE, PINK, VIOLET]
                        .into_iter()
                        .chain(SERIES)
                    {
                        let ratio = sh_set_palette_contrast(hex(colors[&role]), hex(colors[&bg]));
                        let minimum = if SERIES.contains(&role) { 3. } else { 4.5 };
                        assert!(
                            ratio >= minimum,
                            "{} dark={dark} #{role:x} on #{bg:x} has contrast {ratio}",
                            pref.palette
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn dusk_custom_tokens_override_only_their_own_mode() {
        let mut pref = dusk_pref();
        let day = tokens(&pref, false);
        assert_eq!(tokens(&pref, true)["bg"].to_lowercase(), hex(BG));
        pref.palette = "custom".into();
        pref.custom.base = "dusk".into();
        pref.custom.dark.insert("bg".into(), "#101522".into());
        assert_eq!(tokens(&pref, true)["bg"], "#101522");
        assert_eq!(tokens(&pref, false)["bg"], day["bg"]);
    }
}
