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
        }
        let mut colors = stack().gap(px(8.));
        let mut group = row().gap(px(10.)).w_full();
        let presets = sh_set_palette_presets();
        let count = presets.len();
        let mut description = None;
        let custom = host::managed()
            || !pref.custom.dark.is_empty()
            || !pref.custom.light.is_empty()
            || pref.palette == "custom";
        let entries = presets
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
            let customize = id == "custom" && host::managed();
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
                    rems(3.8)
                } else if narrow {
                    rems(4.75)
                } else {
                    rems(4.125)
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
                .child(if narrow {
                    row()
                        .gap(px(20.))
                        .flex_wrap()
                        .w_full()
                        .child(strip)
                        .child(setting(&name, hint).min_w(rems(8.)))
                        .when(active, |r| r.child(hig::icon(Glyph::Check, BLUE, 16.)))
                } else {
                    stack()
                        .gap_2()
                        .w_full()
                        .child(if customize {
                            row().child(hig::icon(Glyph::SlidersHorizontal, BLUE, 16.))
                        } else {
                            strip
                        })
                        .child(
                            row()
                                .child(label(name).text_size(rems(0.8125)).flex_1().truncate())
                                .when(active || customize, |r| {
                                    r.child(hig::icon(
                                        if customize {
                                            Glyph::ArrowUpRight
                                        } else {
                                            Glyph::Check
                                        },
                                        BLUE,
                                        15.,
                                    ))
                                }),
                        )
                })
                .on_click(cx.listener(move |s, _, w, cx| {
                    if customize {
                        s.preferences_request(json!({"editor":"appearance"}), cx);
                    } else {
                        s.change_appearance(json!({"appearance":{"palette":id}}), w, cx)
                    }
                }));
            if narrow {
                colors = colors.child(tile);
                if active && focused {
                    colors = colors.child(
                        row().child(
                            link(
                                "customize-colors",
                                "Customize colors ↗",
                                cx,
                                |s, _, cx| s.pref_editor("appearance", cx),
                            )
                            .text_color(rgb(BLUE))
                            .disabled(!host::managed())
                            .tooltip("Customize light and dark colors in the Mac app."),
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
        .when_some(description,|d,(name,hint)|d.child(row().flex_wrap().child(label(name)).child(meta(hint).flex_1())
            .child(link("reset-theme","Reset theme…",cx,|s,w,cx|{
                s.form("Reset theme to system appearance and default colors?","Reset theme",vec![],w,cx,|s,_,w,cx|{
                    let defaults=ShSetAppearancePreference::default();
                    let palette=if host::managed(){defaults.palette}else{"dusk".into()};
                    s.change_appearance(json!({"appearance":{"mode":defaults.mode,"palette":palette}}),w,cx);
                    Ok(())
                })
            }))))
        .when(!focused,|d|d.child(pref_hint("The five colors show the dark and light backgrounds, accent, success and attention.",MUTED)))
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
