use super::super::desktop::patch;
use super::*;

impl Workspace {
    pub(super) fn personal_appearance(&self, cx: &Cx) -> Div {
        let focused = self.hub.tools.prefs.destination.as_deref() == Some("Palette");
        if focused {
            return self.appearance_theme(true, cx);
        }
        let mut tabs = vec!["Theme", "Text & avatars", "Conversation"];
        if self.desktop.preferences.is_object() {
            tabs.push("Sidebar & pins");
        }
        pref_body()
            .child(self.pref_tabs(&tabs, cx))
            .child(match self.pref_tab() {
                1 => self.text_preferences(cx),
                2 => self.appearance_settings(cx),
                3 => self.native_settings("appearance", cx),
                _ => self.appearance_theme(false, cx),
            })
    }
    fn appearance_theme(&self, focused: bool, cx: &Cx) -> Div {
        use vesper_client_shell::settings::palette_tokens::*;
        let pref = self.appearance_preference();
        let narrow = focused || !self.roomy(cx);
        let mut content = pref_body();
        if !focused {
            let mut modes = row()
                .gap_0()
                .max_w_full()
                .flex_wrap()
                .rounded(px(8.))
                .bg(rgb(BG))
                .border_1()
                .border_color(rgb(BORDER));
            for (id, title) in [("system", "System"), ("light", "Light"), ("dark", "Dark")] {
                modes = modes.child(tab(id, title, pref.mode == id).min_w(rems(5.)).on_click(
                    cx.listener(move |s, _, w, cx| {
                        s.change_appearance(json!({"appearance":{"mode":id}}), w, cx)
                    }),
                ));
            }
            content = content.child(
                row()
                    .flex_wrap()
                    .px_5()
                    .child(setting(
                        "Appearance",
                        "System follows the light or dark setting on this device.",
                    ))
                    .child(modes),
            );
            // Curated Shell Atmosphere picker (Evening Star, Solstice, Twilight, Graphite)
            let dark_mode = crate::shell::palette::dark();
            let atmospheres = [
                (
                    "evening-star",
                    "Evening Star",
                    "Default",
                    if dark_mode {
                        (0x1a2038, 0x1a3136)
                    } else {
                        (0xe4ebf7, 0xebf3f2)
                    },
                ),
                (
                    "solstice",
                    "Solstice",
                    "Warm horizon",
                    if dark_mode {
                        (0x1a2034, 0x302820)
                    } else {
                        (0xeaecf5, 0xf5efe6)
                    },
                ),
                (
                    "twilight",
                    "Twilight",
                    "Dusk plum",
                    if dark_mode {
                        (0x231b35, 0x352224)
                    } else {
                        (0xebe7f5, 0xf5ece8)
                    },
                ),
                (
                    "graphite",
                    "Graphite",
                    "Pure neutral",
                    if dark_mode {
                        (0x131316, 0x18181b)
                    } else {
                        (0xf7f7f8, 0xfafafa)
                    },
                ),
            ];
            let sheet_hex = if dark_mode { 0x18181b } else { 0xffffff };
            let mut atm_row = row().gap(px(8.)).w_full().flex_wrap();
            for (id, name, subtitle, (start, end)) in atmospheres {
                let selected = pref.palette == id;
                let preview = div()
                    .w_full()
                    .h(px(24.))
                    .rounded(px(5.))
                    .p(px(4.))
                    .pl(px(18.))
                    .pt(px(6.))
                    .bg(linear_gradient(
                        115.,
                        linear_color_stop(gpui::rgb(start), 0.),
                        linear_color_stop(gpui::rgb(end), 1.),
                    ))
                    .child(
                        div()
                            .size_full()
                            .rounded(px(3.))
                            .bg(gpui::rgb(sheet_hex))
                            .border_1()
                            .border_color(rgb(BORDER)),
                    );
                atm_row = atm_row.child(
                    div().flex_1().min_w(px(120.)).child(
                        Button::new(SharedString::from(format!("shell-atmosphere-{id}")))
                            .ghost()
                            .w_full()
                            .h_auto()
                            .p(px(5.))
                            .rounded(px(8.))
                            .bg(rgb(SURFACE))
                            .border_1()
                            .border_color(rgb(if selected { BLUE } else { hig::LINE }))
                            .accessibility_label(if selected {
                                format!("{name} shell atmosphere, selected")
                            } else {
                                format!("{name} shell atmosphere")
                            })
                            .debug_selector(move || format!("palette-tile-{id}"))
                            .child(
                                stack().gap(px(4.)).w_full().child(preview).child(
                                    row()
                                        .gap(px(5.))
                                        .px(px(2.))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(TEXT))
                                                .child(name),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(rgb(if selected {
                                                    BLUE
                                                } else {
                                                    hig::SOFT
                                                }))
                                                .child(subtitle),
                                        ),
                                ),
                            )
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.change_appearance(json!({"appearance":{"palette":id}}), w, cx)
                            })),
                    ),
                );
            }
            content = content.child(
                stack()
                    .gap(px(6.))
                    .child(pref_header("Shell atmosphere"))
                    .child(atm_row),
            );
        }
        let mut colors = stack().gap(px(8.));
        let mut group = row().gap(px(10.)).w_full();
        let presets = sh_set_palette_presets();
        let mut description = presets
            .iter()
            .find(|p| p.id == pref.palette)
            .map(|p| (p.name.clone(), p.description.clone()));
        let custom = true;
        let filtered: Vec<_> = presets
            .into_iter()
            .filter(|p| {
                focused
                    || !matches!(
                        p.id.as_str(),
                        "evening-star" | "solstice" | "twilight" | "graphite"
                    )
            })
            .collect();
        let count = filtered.len();
        let entries = filtered
            .into_iter()
            .map(|p| (p.id, p.name, p.description))
            .chain(custom.then(|| {
                (
                    "custom".to_string(),
                    "Custom".to_string(),
                    format!("Based on {}", pref.custom.base),
                )
            }));
        for (i, (id, name, hint)) in entries.enumerate() {
            let active = pref.palette == id;
            let hint = if focused {
                match id.as_str() {
                    "macos" => "Matches this Mac".into(),
                    "neutral" => "Balanced gray and violet".into(),
                    _ => hint,
                }
            } else {
                hint
            };
            let sample = ShSetAppearancePreference {
                palette: id.clone(),
                ..pref.clone()
            };
            let dark = crate::shell::palette::tokens(&sample, true);
            let light = crate::shell::palette::tokens(&sample, false);
            let mode = if crate::shell::palette::dark() {
                &dark
            } else {
                &light
            };
            let swatches = [
                &dark["bg"],
                &light["bg"],
                &mode["accent"],
                &mode["state-done"],
                &mode["state-human"],
            ];
            let strip = row()
                .when(narrow, |r| r.w(rems(7.)))
                .when(!narrow, |r| r.w_full())
                .gap(px(2.))
                .children(swatches.into_iter().map(|hex| {
                    // Swatches show the preset itself, even if it matches another role key.
                    let c =
                        u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or_default();
                    div()
                        .flex_1()
                        .h(if narrow { px(32.) } else { px(16.) })
                        .rounded(px(4.))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .bg(gpui::rgb(c))
                }));

            if active {
                description = Some((name.clone(), hint.clone()));
            }
            let customize = id == "custom";
            let focus = self
                .hub
                .tools
                .prefs
                .personal
                .palette_focus
                .as_ref()
                .filter(|_| active && focused);
            let tile = Button::new(("palette", i))
                .ghost()
                .w_full()
                .h_auto()
                .min_h(if focused {
                    rems(3.5)
                } else if narrow {
                    rems(4.5)
                } else {
                    rems(3.4)
                })
                .rounded(px(10.))
                .border_1()
                .when_some(focus, |b, handle| b.track_focus(handle).border_2())
                .border_color(rgb(if active { BLUE } else { BORDER }))
                .bg(rgb(if active { hig::SELECTED } else { SURFACE }))
                .accessibility_label(if active {
                    format!("{name}, selected")
                } else {
                    name.clone()
                })
                .tooltip(hint.clone())
                .debug_selector({
                    let id = id.clone();
                    move || format!("palette-tile-{id}")
                })
                .child(if narrow {
                    row()
                        .gap(px(20.))
                        .flex_wrap()
                        .w_full()
                        .child(strip)
                        .child(setting(&name, hint).min_w(rems(8.)))
                        .when(active, |r| r.child(hig::icon(Glyph::Check, BLUE, 16.)))
                } else {
                    stack().gap_2().w_full().child(strip).child(
                        row()
                            .child(label(name).text_size(rems(0.8125)).flex_1().truncate())
                            .when(active || customize, |r| {
                                r.child(hig::icon(
                                    if active {
                                        Glyph::Check
                                    } else {
                                        Glyph::SlidersHorizontal
                                    },
                                    BLUE,
                                    15.,
                                ))
                            }),
                    )
                })
                .on_click(cx.listener(move |s, _, w, cx| {
                    if customize {
                        s.start_custom_palette(w, cx);
                    } else {
                        s.change_appearance(json!({"appearance":{"palette":id}}), w, cx)
                    }
                }));
            if narrow {
                colors = colors.child(tile);
                if active && focused {
                    colors = colors.child(
                        row().child(
                            link("customize-colors", "Customize colors", cx, |s, w, cx| {
                                s.hub.tools.prefs.destination = None;
                                s.start_custom_palette(w, cx);
                            })
                            .text_color(rgb(BLUE)),
                        ),
                    );
                }
                continue;
            }
            group = group.child(div().flex_1().min_w_0().child(tile));
            if i % 5 == 4 || i + 1 == count + usize::from(custom) {
                for _ in i % 5 + 1..5 {
                    group = group.child(div().flex_1());
                }
                colors = colors.child(group);
                group = row().gap(px(10.)).w_full();
            }
        }
        let contrast = sh_set_palette_contrast(
            format!("#{:06x}", crate::shell::palette::raw(TEXT)),
            format!("#{:06x}", crate::shell::palette::raw(SURFACE)),
        );

        let title = pref_header("Color palette").child(if focused {
            meta(format!("{count} presets"))
        } else {
            pref_status(
                format!("Text contrast {contrast:.1} ∶ 1"),
                if contrast >= 4.5 { GREEN } else { GOLD },
            )
        });
        content.child(stack().gap_3().child(title).child(colors))
        .when_some(description,|d,(name,hint)|d.child(row().flex_wrap().gap_3().child(label(name)).child(meta(hint).flex_1())
            .when(pref.palette != "custom", |r| {
                r.child(link("customize-this-palette", "Customize this palette", cx, |s, w, cx| {
                    s.start_custom_palette(w, cx)
                }).text_color(rgb(BLUE)).debug_selector(|| "palette-customize-btn".into()))
            })
            .child(link("export-palette-json", "Export JSON", cx, |s, w, cx| {
                let json = sh_set_export_palette_json(s.appearance_preference());
                cx.write_to_clipboard(ClipboardItem::new_string(json.clone()));
                s.result_sheet("Exported palette JSON (copied to clipboard)", &json, w, cx);
            }))
            .child(link("import-palette-json", "Import JSON…", cx, |s, w, cx| {
                s.form(
                    "Import palette JSON",
                    "Import",
                    vec![area("Palette JSON", "")],
                    w,
                    cx,
                    |s, f, w, cx| {
                        let imported = match sh_set_import_palette_json(
                            f["Palette JSON"].as_bytes().to_vec(),
                            s.appearance_preference(),
                        ) {
                            ShSetPaletteImportResult::Ok { preference } => preference,
                            ShSetPaletteImportResult::TooLarge => {
                                return Err("Palette JSON exceeds the 40 KB limit.".into());
                            }
                            ShSetPaletteImportResult::InvalidFormat => {
                                return Err("Enter a valid Vesper palette JSON (version 1).".into());
                            }
                        };
                        s.change_appearance(
                            json!({
                                "appearance": {
                                    "palette": imported.palette,
                                    "custom": {
                                        "base": imported.custom.base,
                                        "dark": imported.custom.dark,
                                        "light": imported.custom.light,
                                    }
                                }
                            }),
                            w,
                            cx,
                        );
                        Ok(())
                    },
                )
            }))
            .child(link("reset-theme","Reset theme…",cx,|s,w,cx|{
                s.form("Reset theme to system appearance and default colors?","Reset theme",vec![],w,cx,|s,_,w,cx|{
                    let defaults=ShSetAppearancePreference::default();
                    let palette=if host::managed(){defaults.palette}else{"evening-star".into()};
                    s.change_appearance(json!({"appearance":{"mode":defaults.mode,"palette":palette}}),w,cx);
                    Ok(())
                })
            }))))
        .when(pref.palette == "custom" && !focused, |d| d.child(self.custom_palette_editor(&pref, cx)))
        .when(!focused,|d|d.child(pref_hint("The five colors show the dark and light backgrounds, accent, success and attention.",MUTED)))
    }

    pub(in super::super) fn start_custom_palette(&mut self, w: &mut Window, cx: &mut Cx) {
        let pref = self.appearance_preference();
        let base = if pref.palette == "custom" {
            pref.custom.base.clone()
        } else {
            pref.palette.clone()
        };
        if pref.palette != "custom" {
            self.change_appearance(
                json!({
                    "appearance": {
                        "palette": "custom",
                        "custom": {
                            "base": base,
                            "dark": pref.custom.dark,
                            "light": pref.custom.light,
                        }
                    }
                }),
                w,
                cx,
            );
        }
        self.set_pref_tab(0, cx);
        let dark = self
            .hub
            .tools
            .prefs
            .personal
            .palette_edit_dark
            .unwrap_or_else(crate::shell::palette::dark);
        let token = self
            .hub
            .tools
            .prefs
            .personal
            .palette_token
            .clone()
            .unwrap_or_else(|| "accent".into());
        self.select_palette_token(token, dark, w, cx);
    }

    fn select_palette_token(&mut self, token: String, dark: bool, w: &mut Window, cx: &mut Cx) {
        use vesper_client_shell::settings::palette_tokens::*;
        let pref = self.appearance_preference();
        let resolved = sh_set_palette_resolved_raw_tokens(
            pref,
            if dark { "dark" } else { "light" }.into(),
            None,
        );
        let hex = resolved
            .get(&token)
            .cloned()
            .unwrap_or_else(|| "#000000".into())
            .chars()
            .take(7)
            .collect::<String>()
            .to_lowercase();
        let p = &mut self.hub.tools.prefs.personal;
        p.palette_edit_dark = Some(dark);
        p.palette_token = Some(token);
        p.palette_error = None;
        if let Some(input) = &p.palette_hex {
            input.update(cx, |s, cx| s.set_value(hex, w, cx));
        } else {
            p.palette_hex = Some(cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder("#rrggbb")
                    .default_value(hex)
            }));
        }
        cx.notify();
    }

    fn custom_palette_editor(
        &self,
        pref: &vesper_client_shell::settings::palette_tokens::ShSetAppearancePreference,
        cx: &Cx,
    ) -> Div {
        use vesper_client_shell::settings::palette_tokens::*;
        let p = &self.hub.tools.prefs.personal;
        let edit_dark = p
            .palette_edit_dark
            .unwrap_or_else(crate::shell::palette::dark);
        let active_key = p.palette_token.as_deref().unwrap_or("accent");
        let resolved = sh_set_palette_resolved_raw_tokens(
            pref.clone(),
            if edit_dark { "dark" } else { "light" }.into(),
            None,
        );
        let overrides = if edit_dark {
            &pref.custom.dark
        } else {
            &pref.custom.light
        };
        let warnings = sh_set_palette_contrast_warnings(resolved.clone());

        let presets: Vec<(String, String)> = sh_set_palette_presets()
            .into_iter()
            .map(|preset| (preset.id, preset.name))
            .collect();
        let base_picker = models::picker(
            "custom-palette-base".into(),
            "Base palette".into(),
            &pref.custom.base,
            presets,
            false,
            cx,
            |s, base, w, cx| {
                s.change_appearance(json!({"appearance":{"custom":{"base":base}}}), w, cx);
                let key = s
                    .hub
                    .tools
                    .prefs
                    .personal
                    .palette_token
                    .clone()
                    .unwrap_or_else(|| "accent".into());
                let dark = s
                    .hub
                    .tools
                    .prefs
                    .personal
                    .palette_edit_dark
                    .unwrap_or_else(crate::shell::palette::dark);
                s.select_palette_token(key, dark, w, cx);
            },
        );

        let variant_bar = row()
            .gap_1()
            .p_1()
            .rounded_lg()
            .bg(rgb(hig::SUNKEN))
            .child(
                tab("palette-edit-dark", "Dark colors", edit_dark)
                    .debug_selector(|| "palette-variant-dark".into())
                    .on_click(cx.listener(|s, _, w, cx| {
                        let key = s
                            .hub
                            .tools
                            .prefs
                            .personal
                            .palette_token
                            .clone()
                            .unwrap_or_else(|| "accent".into());
                        s.select_palette_token(key, true, w, cx);
                    })),
            )
            .child(
                tab("palette-edit-light", "Light colors", !edit_dark)
                    .debug_selector(|| "palette-variant-light".into())
                    .on_click(cx.listener(|s, _, w, cx| {
                        let key = s
                            .hub
                            .tools
                            .prefs
                            .personal
                            .palette_token
                            .clone()
                            .unwrap_or_else(|| "accent".into());
                        s.select_palette_token(key, false, w, cx);
                    })),
            );

        let token_chip = |key: String, idx: usize| {
            let hex = resolved.get(&key).map(String::as_str).unwrap_or("#000000");
            let c = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or_default();
            let selected = key == active_key;
            let customized = overrides.contains_key(&key);
            let title = sh_set_palette_token_title(key.clone());
            let click_key = key.clone();
            let sel_key = key.clone();
            Button::new((SharedString::from(format!("ptok-{key}")), idx))
                .ghost()
                .small()
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(if selected { BLUE } else { BORDER }))
                .bg(rgb(if selected { hig::SELECTED } else { SURFACE }))
                .accessibility_label(format!("{title} {hex}"))
                .tooltip(format!("{title} ({key}) · {hex}"))
                .debug_selector(move || format!("palette-token-{sel_key}"))
                .child(
                    row()
                        .gap_2()
                        .child(
                            div()
                                .size(px(14.))
                                .rounded_full()
                                .border_1()
                                .border_color(rgb(BORDER))
                                .bg(gpui::rgb(c)),
                        )
                        .child(meta(title).text_color(rgb(TEXT)))
                        .when(customized, |r| {
                            r.child(div().size(px(6.)).rounded_full().bg(rgb(BLUE)))
                        }),
                )
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.select_palette_token(click_key.clone(), edit_dark, w, cx);
                }))
        };

        let mut token_groups = stack().gap_3();
        for (gi, group_spec) in sh_set_palette_editor_groups().into_iter().enumerate() {
            let mut chips = row().flex_wrap().gap_2();
            for (ki, key) in group_spec.keys.into_iter().enumerate() {
                chips = chips.child(token_chip(key, gi * 32 + ki));
            }
            token_groups = token_groups.child(
                stack()
                    .gap_2()
                    .child(meta(group_spec.label).font_weight(FontWeight::SEMIBOLD))
                    .child(chips),
            );
        }
        let adv_open = p.palette_advanced;
        token_groups = token_groups.child(
            stack()
                .gap_2()
                .child(
                    link(
                        "toggle-advanced-palette",
                        if adv_open {
                            "Hide advanced color overrides"
                        } else {
                            "Advanced color overrides…"
                        },
                        cx,
                        |s, _, cx| {
                            s.hub.tools.prefs.personal.palette_advanced ^= true;
                            cx.notify();
                        },
                    )
                    .text_color(rgb(BLUE)),
                )
                .when(adv_open, |s| {
                    let mut chips = row().flex_wrap().gap_2();
                    for (ki, key) in sh_set_palette_advanced_color_keys().into_iter().enumerate() {
                        chips = chips.child(token_chip(key, 500 + ki));
                    }
                    s.child(chips)
                }),
        );

        let active_hex = resolved
            .get(active_key)
            .cloned()
            .unwrap_or_else(|| "#000000".into());
        let swatch_rgb =
            u32::from_str_radix(active_hex.trim_start_matches('#'), 16).unwrap_or_default();
        let variant_field = if edit_dark { "dark" } else { "light" };
        let active_key_owned = active_key.to_owned();
        let active_key_reset = active_key.to_owned();
        let is_customized = overrides.contains_key(active_key);
        let has_any_overrides = !overrides.is_empty();

        let mut inspector = stack()
            .p_4()
            .rounded_lg()
            .gap_3()
            .bg(rgb(hig::SUNKEN))
            .border_1()
            .border_color(rgb(BORDER))
            .child(
                row()
                    .flex_wrap()
                    .gap_3()
                    .child(
                        div()
                            .size(px(24.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .bg(gpui::rgb(swatch_rgb)),
                    )
                    .child(
                        stack()
                            .flex_1()
                            .min_w(rems(8.))
                            .child(
                                label(sh_set_palette_token_title(active_key.to_owned()))
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(meta(format!("{active_key} · {active_hex}"))),
                    ),
            );

        if let Some(hex_input) = &p.palette_hex {
            let hex_ref = hex_input.clone();
            inspector = inspector.child(
                row()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .w(rems(10.))
                            .child(Input::new(hex_input).aria_label("Hex color")),
                    )
                    .child(
                        link("apply-palette-hex", "Apply", cx, move |s, w, cx| {
                            let raw = hex_ref.read(cx).value().trim().to_lowercase();
                            if !sh_set_palette_is_opaque_hex(raw.clone()) {
                                s.hub.tools.prefs.personal.palette_error =
                                    Some("Enter #rrggbb (e.g. #7864d9).".into());
                                cx.notify();
                                return;
                            }
                            s.hub.tools.prefs.personal.palette_error = None;
                            let current = s.appearance_preference();
                            let mut map = if edit_dark {
                                current.custom.dark
                            } else {
                                current.custom.light
                            };
                            map.insert(active_key_owned.clone(), raw);
                            s.change_appearance(
                                json!({"appearance":{"palette":"custom","custom":{(variant_field):map}}}),
                                w,
                                cx,
                            );
                        })
                        .primary()
                        .debug_selector(|| "palette-hex-apply".into()),
                    )
                    .child(
                        pref_button(link(
                            "reset-palette-token",
                            "Reset color",
                            cx,
                            move |s, w, cx| {
                                let current = s.appearance_preference();
                                let mut map = if edit_dark {
                                    current.custom.dark
                                } else {
                                    current.custom.light
                                };
                                map.remove(&active_key_reset);
                                s.change_appearance(
                                    json!({"appearance":{"custom":{(variant_field):map}}}),
                                    w,
                                    cx,
                                );
                                s.select_palette_token(active_key_reset.clone(), edit_dark, w, cx);
                            },
                        ))
                        .disabled(!is_customized)
                        .debug_selector(|| "palette-reset-token".into()),
                    )
                    .child(
                        pref_button(link(
                            "reset-palette-variant",
                            if edit_dark {
                                "Reset dark colors"
                            } else {
                                "Reset light colors"
                            },
                            cx,
                            move |s, w, cx| {
                                s.change_appearance(
                                    json!({"appearance":{"custom":{(variant_field):{}}}}),
                                    w,
                                    cx,
                                );
                                let key = s
                                    .hub
                                    .tools
                                    .prefs
                                    .personal
                                    .palette_token
                                    .clone()
                                    .unwrap_or_else(|| "accent".into());
                                s.select_palette_token(key, edit_dark, w, cx);
                            },
                        ))
                        .text_color(rgb(RED))
                        .disabled(!has_any_overrides)
                        .debug_selector(|| "palette-reset-variant".into()),
                    ),
            );
        } else {
            let key_init = active_key.to_owned();
            inspector = inspector.child(pref_button(link(
                "edit-palette-token",
                "Edit hex color…",
                cx,
                move |s, w, cx| s.select_palette_token(key_init.clone(), edit_dark, w, cx),
            )));
        }

        if let Some(err) = &p.palette_error {
            inspector = inspector.child(pref_hint(err.clone(), RED));
        }

        let contrast_banner = if warnings.is_empty() {
            pref_hint("Text contrast passes 4.5:1 on the preview surfaces.", GREEN)
        } else {
            let summary = warnings
                .iter()
                .take(4)
                .map(|w| format!("{}: {:.2}:1", w.name, w.ratio))
                .collect::<Vec<_>>()
                .join(" · ");
            pref_hint(
                format!(
                    "{} text combinations fall below 4.5:1 contrast ({summary})",
                    warnings.len()
                ),
                GOLD,
            )
        };

        pref_group()
            .p_5()
            .gap_4()
            .child(
                row()
                    .flex_wrap()
                    .gap_3()
                    .child(
                        stack()
                            .flex_1()
                            .min_w(rems(10.))
                            .child(label("Customize palette").font_weight(FontWeight::SEMIBOLD))
                            .child(meta("Override Dark and Light tokens individually.")),
                    )
                    .child(base_picker)
                    .child(variant_bar),
            )
            .child(inspector)
            .child(token_groups)
            .child(contrast_banner)
    }
    fn text_preferences(&self, cx: &Cx) -> Div {
        use vesper_client_shell::settings::palette_tokens::*;
        let pref = self.appearance_preference();
        let select =
            |path: &'static str, title: &'static str, current: &str, options: &[(&str, &str)]| {
                let mut r = row().flex_wrap().child(label(title).flex_1());
                for (i, &(id, name)) in options.iter().enumerate() {
                    let change = patch(path, json!(id));
                    r = r.child(tab((path, i), name.to_owned(), current == id).on_click(
                        cx.listener(move |s, _, w, cx| s.change_appearance(change.clone(), w, cx)),
                    ));
                }
                r
            };
        let mut scale = row()
            .flex_wrap()
            .child(label("Reading size").flex_1())
            .child(muted(sh_set_content_text_percent_label(
                pref.content_text_scale,
            )));
        for (text, next) in [
            ("−", pref.content_text_scale - 0.05),
            ("Reset", 1.),
            ("+", pref.content_text_scale + 0.05),
        ] {
            scale=scale.child(link(text,text,cx,move|s,w,cx|s.change_appearance(json!({"appearance":{"contentTextScale":sh_set_clamp_content_text_scale(next)}}),w,cx)));
        }

        pref_group()
            .p_5()
            .gap_5()
            .child(select(
                "appearance.textSize",
                "Interface text size",
                &pref.text_size,
                &[
                    ("xsmall", "80%"),
                    ("small", "92%"),
                    ("default", "100%"),
                    ("large", "112%"),
                    ("larger", "125%"),
                    ("xlarge", "140%"),
                    ("xxlarge", "155%"),
                    ("xxxlarge", "175%"),
                ],
            ))
            .child(scale)
            .child(select(
                "appearance.chatAvatarSize",
                "Chat avatar size",
                &pref.chat_avatar_size,
                &[("small", "Small"), ("medium", "Medium"), ("large", "Large")],
            ))
    }
}

#[cfg(all(test, feature = "snapshots"))]
mod tests {
    use super::*;

    fn click(ui: &mut VisualTestContext, name: &'static str) {
        let bounds = ui
            .debug_bounds(name)
            .unwrap_or_else(|| panic!("Missing {name}"));
        ui.simulate_click(bounds.center(), Default::default());
        ui.run_until_parked();
    }

    #[gpui::test]
    fn custom_palette_editor_applies_and_resets_hex_overrides_inline(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut view = None;
        let handle = cx.open_window(size(px(1100.), px(960.)), |w, cx| {
            let ws = cx.new(|cx| Workspace::new(w, cx));
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let ws = view.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);

        ui.update(|w, cx| ws.update(cx, |s, cx| s.settings_page("appearance", w, cx)));
        ui.run_until_parked();

        click(&mut ui, "palette-customize-btn");
        ui.read(|cx| {
            let pref = ws.read(cx).appearance_preference();
            assert_eq!(pref.palette, "custom");
        });

        // Switch to Dark colors, enter a custom hex, and apply.
        click(&mut ui, "palette-variant-dark");
        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                let hex = s.hub.tools.prefs.personal.palette_hex.as_ref().unwrap();
                hex.update(cx, |i, cx| i.set_value("#7864d9", w, cx));
            });
        });
        ui.run_until_parked();
        click(&mut ui, "palette-hex-apply");
        ui.read(|cx| {
            let pref = ws.read(cx).appearance_preference();
            assert_eq!(
                pref.custom.dark.get("accent").map(String::as_str),
                Some("#7864d9")
            );
        });

        // Reset that single token and verify it is cleared.
        click(&mut ui, "palette-reset-token");
        ui.read(|cx| {
            let pref = ws.read(cx).appearance_preference();
            assert!(!pref.custom.dark.contains_key("accent"));
        });
    }
}
