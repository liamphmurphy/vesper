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

struct Palette {
    colors: HashMap<u32, u32>,
    dark: bool,
    revision: u64,
}
impl Palette {
    fn new(t: Tokens, dark: bool, revision: u64) -> Self {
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
            dark,
            revision,
        }
    }
}
fn default_pref() -> ShSetAppearancePreference {
    ShSetAppearancePreference {
        palette: "dusk".into(),
        ..Default::default()
    }
}
thread_local! {
    static CURRENT:RefCell<Palette>=RefCell::new(Palette::new(tokens(&default_pref(),true),true,0));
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
            accent_foreground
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
            sidebar_accent_foreground,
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
        *p = Palette::new(
            tokens(&default_pref(), mode == ThemeMode::Dark),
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
        let next = Palette::new(tokens(&pref, dark), dark, revision().wrapping_add(1));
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

    // Keep the offline guide tied to the same inputs and paint-time
    // adjustments as a window, including inherited series and mixed tints.
    #[test]
    fn desktop_guidelines_match_dusk() {
        let mode = |dark| {
            let tokens = tokens(&default_pref(), dark);
            let colors = Palette::new(tokens.clone(), dark, 1).colors;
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
            let t = tokens(&default_pref(), dark);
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
        for preset in presets {
            let pref = ShSetAppearancePreference {
                palette: preset.id,
                ..Default::default()
            };
            for dark in [true, false] {
                let colors = Palette::new(tokens(&pref, dark), dark, 1).colors;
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
        let mut pref = default_pref();
        let day = tokens(&pref, false);
        assert_eq!(tokens(&pref, true)["bg"].to_lowercase(), hex(BG));
        pref.palette = "custom".into();
        pref.custom.base = "dusk".into();
        pref.custom.dark.insert("bg".into(), "#101522".into());
        assert_eq!(tokens(&pref, true)["bg"], "#101522");
        assert_eq!(tokens(&pref, false)["bg"], day["bg"]);
    }
}
