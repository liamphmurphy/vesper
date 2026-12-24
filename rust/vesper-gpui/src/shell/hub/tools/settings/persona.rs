//! The profile and expanded editor share the resource form's input entities.
use super::*;
use gpui_component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_component::input::InputEvent;

const SWATCHES: [u32; 6] = [0x8b1e3f, 0xed8380, 0xe7b759, 0x6aa89b, 0x74baf1, 0xb596f5];
const REPOS: &str = "Repositories · comma separated";

pub(in crate::shell::hub::tools) struct PersonaEditor {
    portrait: Value,
    swatches: [u32; 6],
    picker: Entity<ColorPickerState>,
    fullscreen: bool,
    scroll: ScrollHandle,
}

fn color(value: &str) -> Option<u32> {
    let hex = value.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

fn validate(name: &str, value: &str) -> Option<&'static str> {
    match name {
        "Name" if value.trim().is_empty() => Some("Enter a name."),
        "Color" if color(value).is_none() => Some("Use six hex digits, like #548BFF."),
        _ => None,
    }
}

impl Form {
    pub(super) fn persona_line(&self, name: &str) -> &Entity<InputState> {
        self.fields
            .iter()
            .find_map(|(key, e)| match e {
                Editor::Line(i) if *key == name => Some(i),
                _ => None,
            })
            .expect("persona text field")
    }

    fn persona_area(&self, name: &str) -> &Entity<TextareaState> {
        self.fields
            .iter()
            .find_map(|(key, e)| match e {
                Editor::Area(i) if *key == name => Some(i),
                _ => None,
            })
            .expect("persona multiline field")
    }
}

impl PersonaEditor {
    pub(super) fn new(f: &mut Form, portrait: Value, w: &mut Window, cx: &mut Cx) -> Self {
        f.validate = Some(validate);
        let input = f.persona_line("Color");
        let initial = color(&input.read(cx).value()).unwrap_or(SWATCHES[0]);
        let picker = cx.new(|cx| ColorPickerState::new(w, cx).default_value(gpui::rgb(initial)));
        let target = input.downgrade();
        cx.subscribe_in(&picker, w, move |s, _, event: &ColorPickerEvent, w, cx| {
            if !s.hub.busy
                && let ColorPickerEvent::Change(Some(value)) = event
                && let Some(target) = target.upgrade()
            {
                // Personas store opaque RGB, even when the picker offers alpha.
                let rgba = Rgba::from(*value);
                let [r, g, b] = [rgba.r, rgba.g, rgba.b].map(|v| (v * 255.).round() as u8);
                target.update(cx, |i, cx| {
                    i.set_value(format!("#{r:02X}{g:02X}{b:02X}"), w, cx)
                });
                cx.notify();
            }
        })
        .detach();
        let target = picker.downgrade();
        cx.subscribe_in(input, w, move |_, input, event: &InputEvent, w, cx| {
            if matches!(event, InputEvent::Change) {
                if let Some(rgb) = color(&input.read(cx).value())
                    && let Some(target) = target.upgrade()
                {
                    target.update(cx, |p, cx| p.set_value(gpui::rgb(rgb), w, cx));
                }
                cx.notify();
            }
        })
        .detach();
        for name in ["Tone", "Harness", "Model", "Reasoning effort"] {
            cx.observe(f.persona_line(name), |_, _, cx| cx.notify())
                .detach();
        }
        cx.observe(f.persona_area(REPOS), |_, _, cx| cx.notify())
            .detach();
        // Keep the original shade available after trying a preset.
        let mut swatches = SWATCHES;
        if !swatches.contains(&initial) {
            swatches[0] = initial;
        }
        Self {
            portrait,
            swatches,
            picker,
            fullscreen: false,
            scroll: ScrollHandle::new(),
        }
    }
}

impl Workspace {
    pub(super) fn toggle_instructions(&mut self, w: &mut Window, cx: &mut Cx) {
        if let Some(f) = &mut self.hub.tools.form
            && let Some(profile) = &mut f.persona
        {
            profile.fullscreen = !profile.fullscreen;
            f.persona_area("Instructions")
                .update(cx, |i, cx| i.focus(w, cx));
            cx.notify();
        }
    }

    pub(in crate::shell::hub::tools) fn persona_editor(
        &self,
        editor: &PersonaEditor,
        f: &Form,
        cx: &Cx,
    ) -> Div {
        let full = editor.fullscreen;
        let wide = self.roomy(cx);
        let busy = self.hub.busy;
        let title = if full {
            "Restore instructions"
        } else {
            "Expand instructions"
        };
        let instructions = stack()
            .gap_3()
            .child(
                row().child(section_title("Instructions").flex_1()).child(
                    Button::new("persona-expand")
                        .ghost()
                        .small()
                        .debug_selector(|| "persona-expand".into())
                        .icon(if full {
                            Glyph::Minimize
                        } else {
                            Glyph::Maximize
                        })
                        .accessibility_label(title)
                        .tooltip(title)
                        .on_click(cx.listener(|s, _, w, cx| s.toggle_instructions(w, cx))),
                ),
            )
            .child(
                Textarea::new(f.persona_area("Instructions"))
                    .aria_label("Instructions")
                    .disabled(busy)
                    .text_size(rems(0.9375))
                    .p_4()
                    .when(full || wide, |i| i.h(relative(1.)).flex_1().min_h_0())
                    .when(!full && !wide, |i| i.h(rems(21.))),
            );
        if full {
            return instructions.flex_1().p_5().capture_key_down(cx.listener(
                |s, e: &KeyDownEvent, w, cx| {
                    if e.keystroke.key == "escape"
                        && !gpui_base::GlobalState::is_in_deferred_context(cx)
                    {
                        cx.stop_propagation();
                        s.toggle_instructions(w, cx);
                    }
                },
            ));
        }
        let content = stack()
            .w_full()
            .max_w(px(1080.))
            .flex_none()
            .gap_6()
            .p_1()
            .child(
                stack()
                    .gap_6()
                    .when(wide, |d| d.flex_row().items_stretch())
                    .child(
                        self.profile_fields(editor, f, cx)
                            .when(wide, |d| d.w(rems(18.)).flex_none()),
                    )
                    .child(instructions.when(wide, |d| d.flex_1())),
            )
            .child(self.persona_tools(f, cx));
        stack()
            .flex_1()
            .items_center()
            .p_5()
            .gap_4()
            .tab_group()
            .child(self.form_header(f, cx).max_w(px(1080.)))
            .child(rule().max_w(px(1080.)))
            .when_some(f.error.clone(), |d, error| {
                d.child(meta(error).text_color(rgb(RED)))
            })
            .child(
                stack()
                    .id("persona-scroll")
                    .track_scroll(&editor.scroll)
                    .w_full()
                    .flex_1()
                    .items_center()
                    .overflow_y_scroll()
                    .child(content),
            )
    }

    fn profile_fields(&self, editor: &PersonaEditor, f: &Form, cx: &Cx) -> Div {
        let busy = self.hub.busy;
        let name = f.line("Name", cx);
        let tone = f.line("Tone", cx);
        let hex = f.line("Color", cx);
        let selected = color(&hex);
        let display = if name.trim().is_empty() {
            "New persona"
        } else {
            name.trim()
        };
        let mut portrait = editor.portrait.clone();
        portrait["name"] = json!(display);
        portrait["color"] = json!(hex);
        let tones = ["Neutral", "Friendly", "Concise", "Formal", "Playful"]
            .map(|t| (t.to_lowercase(), t.to_owned()));
        let tone_label = tones
            .iter()
            .find(|(key, _)| key == &tone)
            .map_or(&tone, |(_, label)| label);
        let preview = row()
            .gap_4()
            .child(character::sized_portrait(
                0,
                display,
                &portrait,
                vesper_client_scenes::character::ScCharacterState::Idle,
                88.,
            ))
            .child(
                stack()
                    .flex_1()
                    .gap_1()
                    .child(title_text(display.to_owned()).truncate())
                    .child(meta(tone_label.clone())),
            );
        let field = |name: &'static str| {
            stack()
                .gap_1()
                .child(label(name))
                .when(f.invalid == Some(name), |d| {
                    d.when_some(validate(name, &f.line(name, cx)), |d, error| {
                        d.child(meta(error).text_color(rgb(RED)))
                    })
                })
        };
        let tone_input = f.persona_line("Tone").clone();
        let swatches = row()
            .max_w(px(320.))
            .gap_1()
            .flex_wrap()
            .justify_between()
            .children(editor.swatches.into_iter().enumerate().map(|(i, tint)| {
                let picker = editor.picker.clone();
                let active = selected == Some(tint);
                let text = format!("#{tint:06X}");
                Button::new(("persona-color", i))
                    .ghost()
                    .rounded_full()
                    .size(px(40.))
                    .p_0()
                    .debug_selector(move || format!("persona-color-{i}"))
                    .accessibility_label(if active {
                        format!("{text} selected")
                    } else {
                        text.clone()
                    })
                    .tooltip(text)
                    .disabled(busy)
                    .when(active, |b| b.border_2().border_color(rgb(TEXT)))
                    .child(
                        row()
                            .size(px(32.))
                            .rounded_full()
                            .bg(gpui::rgb(tint))
                            .justify_center()
                            .when(active, |d| {
                                d.child(
                                    Icon::new(Glyph::Check)
                                        .size(px(18.))
                                        .text_color(gpui::rgb(palette::foreground(tint))),
                                )
                            }),
                    )
                    .on_click(cx.listener(move |_, _, w, cx| {
                        picker.update(cx, |p, cx| p.select_color(gpui::rgb(tint).into(), w, cx))
                    }))
            }));
        let hex_input = Input::new(f.persona_line("Color"))
            .aria_label("Color hex value")
            .disabled(busy)
            .when_some(selected, |i, tint| {
                i.prefix(div().size(px(16.)).rounded(px(4.)).bg(gpui::rgb(tint)))
            })
            .when(!busy, |i| {
                i.suffix(
                    ColorPicker::new(&editor.picker)
                        .small()
                        .icon(Glyph::Palette)
                        .accessibility_label("Choose persona color"),
                )
            });
        stack()
            .gap_4()
            .child(section_title("Profile").min_h(px(24.)))
            .child(preview)
            .child(
                field("Name").child(
                    Input::new(f.persona_line("Name"))
                        .aria_label("Name")
                        .disabled(busy),
                ),
            )
            .child(field("Tone").child(models::picker(
                "persona-tone".into(),
                "Tone".into(),
                &tone,
                tones.into(),
                busy,
                cx,
                move |_, value, w, cx| tone_input.update(cx, |i, cx| i.set_value(value, w, cx)),
            )))
            .child(field("Color").gap_2().child(swatches).child(hex_input))
    }

    fn persona_tools(&self, f: &Form, cx: &Cx) -> Div {
        let defaults = ["Harness", "Model", "Reasoning effort"].map(|name| f.line(name, cx));
        let mut summary = defaults
            .iter()
            .filter(|v| !v.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join(" · ");
        if summary.is_empty() {
            summary = "Default harness, model and effort".into();
        }
        let repos = f.persona_area(REPOS).read(cx).value();
        let repos = parts(&repos);
        let summary = format!(
            "{summary} · {}",
            match repos.as_slice() {
                [] => "No repositories".into(),
                [one] => one.to_string(),
                many => format!("{} repositories", many.len()),
            }
        );
        let open = f.advanced;
        let toggle = Button::new("persona-model-tools")
            .ghost()
            .w_full()
            .h(rems(4.5))
            .px_4()
            .debug_selector(|| "persona-model-tools".into())
            .tooltip(summary.clone())
            .accessibility_label(format!(
                "Model & tools · {summary} · {}",
                if open { "Expanded" } else { "Collapsed" }
            ))
            .child(
                row()
                    .w_full()
                    .gap_3()
                    .child(hig::icon(Glyph::SlidersHorizontal, MUTED, 20.))
                    .child(
                        stack()
                            .flex_1()
                            .child(section_title("Model & tools"))
                            .child(meta(summary).truncate()),
                    )
                    .child(hig::icon(
                        if open {
                            Glyph::ChevronDown
                        } else {
                            Glyph::ChevronRight
                        },
                        MUTED,
                        18.,
                    )),
            )
            .on_click(cx.listener(|s, _, _, cx| {
                if let Some(form) = &mut s.hub.tools.form {
                    form.advanced = !form.advanced;
                    cx.notify();
                }
            }));
        panel().child(toggle).when(open, |d| {
            d.child(
                stack()
                    .p_4()
                    .gap_3()
                    .child(
                        stack()
                            .gap_3()
                            .when(self.roomy(cx), |r| r.flex_row())
                            .children(["Harness", "Model", "Reasoning effort"].map(|name| {
                                stack()
                                    .gap_1()
                                    .when(self.roomy(cx), |r| r.flex_1())
                                    .child(label(name))
                                    .child(
                                        Input::new(f.persona_line(name))
                                            .aria_label(name)
                                            .disabled(self.hub.busy),
                                    )
                            })),
                    )
                    .child(
                        stack()
                            .gap_1()
                            .debug_selector(|| "persona-repositories".into())
                            .child(label(REPOS))
                            .child(
                                Textarea::new(f.persona_area(REPOS))
                                    .aria_label(REPOS)
                                    .disabled(self.hub.busy),
                            ),
                    ),
            )
        })
    }
}
