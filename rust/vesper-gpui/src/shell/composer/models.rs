//! One selection, backed by the server's model catalog. Some harnesses share IDs.
use super::*;
use crate::shell::style as hig;
use gpui_base::Popover;
use vesper_client_chat::chat::composer_modes::cc_chat_picker_effort_label;
use vesper_transport::Method;

/// The API's model for "route the model per turn" (`ChatSession.auto_model`).
const MODEL_AUTO: &str = "auto";
/// The API's effort for "clear the chosen effort": the server then picks one
/// per message.
const EFFORT_AUTOMATIC: &str = "default";

struct Model<'a> {
    id: &'a str,
    label: &'a str,
    harness: &'a str,
    group: &'a str,
    efforts: Vec<&'a str>,
}

fn is_antigravity_orchestrator(harness: &str, id: &str, label: &str) -> bool {
    if harness != "antigravity" {
        return false;
    }
    let trimmed = label.trim();
    let prefix = "orchestrator";
    let label_prefixed = trimmed.len() >= prefix.len()
        && trimmed.is_char_boundary(prefix.len())
        && trimmed[..prefix.len()].eq_ignore_ascii_case(prefix)
        && trimmed[prefix.len()..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
    label_prefixed
        || id
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|tok| tok.eq_ignore_ascii_case(prefix))
}

fn catalog(data: &Value) -> Vec<Model<'_>> {
    let mut rows = vec![];
    for group in data
        .as_array()
        .into_iter()
        .flatten()
        .filter(|g| g["available"] == true)
    {
        let Some(harness) = group["harness"].as_str() else {
            continue;
        };
        for m in group["models"].as_array().into_iter().flatten() {
            let Some(id) = m["id"].as_str() else { continue };
            let label = m["label"].as_str().unwrap_or(id);
            if is_antigravity_orchestrator(harness, id, label) {
                continue;
            }
            rows.push(Model {
                id,
                harness,
                label,
                group: group["label"].as_str().unwrap_or(harness),
                efforts: m["efforts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect(),
            });
        }
    }
    rows
}
fn resolve(rows: &[Model], harness: Option<&str>, id: Option<&str>) -> Option<usize> {
    rows.iter()
        .position(|m| Some(m.id) == id && Some(m.harness) == harness)
        .or_else(|| rows.iter().position(|m| Some(m.id) == id))
}

fn effort_label(e: &str) -> String {
    cc_chat_picker_effort_label(e.to_owned())
}
fn effort_hint(e: &str) -> Option<&'static str> {
    Some(match e {
        "low" => "Fast answers for simple questions.",
        "medium" => "Balances speed and reasoning for everyday work.",
        "high" => "More time to reason through complex tasks.",
        "xhigh" | "max" => "The most time for difficult, multi-step problems.",
        _ => return None,
    })
}
fn choice(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    level: usize,
    model: Option<(AnyElement, String)>,
) -> Button {
    let label = label.into();
    let (art, group) = model.unzip();
    Button::new(id)
        .small()
        .ghost()
        .h(px(if art.is_some() { 44. } else { 32. }))
        .rounded(px(9.))
        .text_size(px(13.))
        .w_full()
        .justify_start()
        .accessibility_label(label.clone())
        .when(selected, |v| {
            v.bg(rgb(hig::SELECTED))
                .text_color(rgb(hig::BLUE))
                .font_weight(FontWeight::SEMIBOLD)
        })
        .children(art)
        .when(level > 0, |b| {
            b.child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(2.))
                    .children((0..4).map(|n| {
                        div()
                            .w(px(3.))
                            .h(px(4. + 3. * n as f32))
                            .rounded(px(1.))
                            .bg(rgb(if n >= level {
                                hig::SOFT
                            } else if selected {
                                hig::BLUE
                            } else {
                                TEXT
                            }))
                    })),
            )
        })
        .child(
            div()
                .debug_selector({
                    let text = label.clone();
                    move || format!("option-{text}")
                })
                .flex_1()
                .min_w_0()
                .child(div().truncate().child(label))
                .when_some(group, |d, g| {
                    d.child(
                        div()
                            .truncate()
                            .text_size(px(11.))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(rgb(MUTED))
                            .child(g),
                    )
                }),
        )
        .when(selected, |v| {
            v.child(Icon::new(IconName::Check).size(px(13.)))
        })
}
fn column(title: &'static str, width: f32, rows: Div, reset: Option<Button>) -> Div {
    div()
        .w(px(width))
        .flex()
        .flex_col()
        .child(
            div()
                .px_3()
                .py_2()
                .text_size(rems(0.8125))
                .text_color(rgb(crate::shell::TEXT))
                .font_weight(FontWeight::SEMIBOLD)
                .flex()
                .items_center()
                .h(px(34.))
                .justify_between()
                .child(title)
                .children(reset),
        )
        .child(rows.id(title).p_1().max_h(px(328.)).overflow_y_scroll())
}
impl Workspace {
    pub(in crate::shell) fn running_model(&self, i: usize) -> Div {
        let d = &self.pages[i];
        let rows = catalog(&self.models);
        let harness = d
            .current_harness
            .as_deref()
            .or(d.extra["harness"].as_str())
            .or(d.options.harness.as_deref());
        let id = d
            .current_model
            .as_deref()
            .or(d.extra["model"].as_str())
            .or(d.options.model.as_deref());
        let label = resolve(&rows, harness, id)
            .map(|n| rows[n].label)
            .or(id)
            .unwrap_or("Auto");
        let effort = d.extra["effort"]
            .as_str()
            .or(d.options.effort.as_deref())
            .filter(|e| *e != "default");
        let caption = effort.map_or_else(
            || label.to_owned(),
            |e| format!("{label} · {}", effort_label(e)),
        );
        div()
            .debug_selector(|| "running-model".into())
            .min_w_0()
            .text_size(rems(0.8125))
            .text_color(rgb(MUTED))
            .child(caption)
    }
    fn model_choice(&self, i: usize) -> (Option<&str>, Option<&str>) {
        let d = &self.pages[i];
        let harness = d
            .options
            .harness
            .as_deref()
            .or(d.extra["harness"].as_str())
            .or(d.current_harness.as_deref())
            .or_else(|| {
                let name = d.persona.as_ref().or(d.fallback_persona.as_ref())?;
                self.personas
                    .iter()
                    .find(|p| &p.name == name)?
                    .default_harness
                    .as_deref()
            });
        (
            harness,
            d.options
                .model
                .as_deref()
                .filter(|m| *m != MODEL_AUTO)
                .or(d.current_model.as_deref()),
        )
    }

    /// Whether the next message routes the model per turn: Auto was picked
    /// here, or the chat already routes and no model was picked since.
    fn routes_model(&self, i: usize) -> bool {
        let d = &self.pages[i];
        match d.options.model.as_deref() {
            Some(m) => m == MODEL_AUTO,
            None => d.extra["auto_model"] == true,
        }
    }

    pub(in crate::shell) fn active_harness(&self) -> Option<&str> {
        let (preferred, id) = self.model_choice(self.composer_page());
        let Some(id) = id else { return preferred };
        let rows = catalog(&self.models);
        resolve(&rows, preferred, Some(id))
            .map(|index| rows[index].harness)
            .or(preferred)
    }

    fn close_model(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        self.model_picker = None;
        self.pages[i].editor.update(cx, |s, cx| s.focus(w, cx));
        cx.notify()
    }

    pub(in crate::shell) fn refresh_models(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.models_refreshing || self.client.is_none() {
            return;
        }
        self.models_refreshing = true;
        self.models_refresh_error = None;
        cx.notify();
        self.request(
            Method::POST,
            "/api/v1/chat-models/refresh".into(),
            None,
            w,
            cx,
            |ws, result, _, _| {
                ws.models_refreshing = false;
                match result {
                    Ok(v) if v.is_array() => {
                        ws.models = v.clone();
                        ws.hub
                            .set_models_catalog(v, ws.route() == Some(Route::Settings));
                        ws.models_refresh_error = None;
                    }
                    Ok(_) => {
                        ws.models_refresh_error = Some("Unexpected model catalog response.");
                    }
                    Err(err) => {
                        ws.models_refresh_error = Some(err);
                    }
                }
            },
        );
    }
    pub(super) fn model_button(&self, i: usize, small: bool, cx: &Context<Self>) -> Popover {
        let d = &self.pages[i];
        let opts = &d.options;
        let rows = catalog(&self.models);
        let auto = self.routes_model(i);
        let (prefer, id) = self.model_choice(i);
        let routed = resolve(&rows, prefer, id).map(|index| &rows[index]);
        // Auto is one choice; the model it last routed to is only a hint.
        let selected = resolve(&rows, prefer, id).filter(|_| !auto);
        let current = routed.filter(|_| !auto);
        // Auto picks the effort with the model, so a pinned level can't apply.
        let effort = opts
            .effort
            .as_deref()
            .or(d.extra["effort"].as_str())
            .filter(|e| {
                !auto && *e != EFFORT_AUTOMATIC && current.is_none_or(|m| m.efforts.contains(e))
            });
        let label = if auto {
            "Auto"
        } else {
            current.map(|m| m.label).or(id).unwrap_or("Auto")
        };
        let caption = effort.map_or_else(
            || label.to_owned(),
            |e| format!("{label} · {}", effort_label(e)),
        );
        let tooltip = match routed.filter(|_| auto) {
            Some(m) => format!("Auto · now {}", m.label),
            None => caption.clone(),
        };
        let open = self.model_picker == Some(i);
        let ink = if open { style::BLUE } else { MUTED };
        let trigger = Button::new("choose-model")
            .debug_selector(|| "picker-trigger".into())
            .rounded_full()
            .small()
            .ghost()
            .accessibility_label(format!("Model and reasoning effort · {caption}"))
            .tooltip(tooltip)
            .when(open, |v| v.bg(rgb(hig::SELECTED)))
            .when_some(routed.map(|m| m.harness).or(prefer), |v, h| {
                v.child(self.harness_character("model", h, 21., false))
            })
            .child(
                div()
                    .max_w(px(if small { 126. } else { 245. }))
                    .text_size(rems(0.8125))
                    .truncate()
                    .text_color(rgb(ink))
                    .font_weight(FontWeight::MEDIUM)
                    .child(caption),
            )
            .child(
                Icon::new(IconName::ChevronDown)
                    .size(px(12.))
                    .text_color(rgb(ink)),
            )
            .disabled(rows.is_empty());
        let popup = |body: Div| {
            bubble::popup(
                ("model-effort", i),
                true,
                trigger,
                self.hub.appearance.still,
                move |_, _, _| body,
            )
            .open(open)
            .on_open_change(cx.listener(move |s, flag: &bool, _, cx| {
                s.model_picker = flag.then_some(i);
                cx.notify()
            }))
        };
        if !open {
            return popup(div());
        }
        // Auto routes within the harness shown, so it keeps that harness.
        let auto_harness = routed.map(|m| m.harness).or(prefer).map(str::to_owned);
        let automatic = div().child(
            choice("auto-model", "Auto", auto, 0, None)
                .icon(Glyph::Sparkles)
                .tooltip("Picks the model and effort for each message")
                .on_click(cx.listener(move |s, _, w, cx| {
                    let o = &mut s.pages[i].options;
                    o.harness = auto_harness.clone();
                    o.model = Some(MODEL_AUTO.into());
                    o.effort = Some(EFFORT_AUTOMATIC.into());
                    s.pages[i].refresh_preparation();
                    s.close_model(i, w, cx)
                })),
        );
        let mut models = div().child(automatic);
        for (index, m) in rows.iter().enumerate() {
            let model = m.id.to_owned();
            let harness = m.harness.to_owned();
            let preserve = effort.filter(|e| m.efforts.contains(e)).map(str::to_owned);
            let close = m.efforts.is_empty();
            models = models.child(
                choice(
                    ("model-row", index),
                    m.label.to_owned(),
                    selected == Some(index),
                    0,
                    Some((
                        self.harness_character("group", m.harness, 22., false)
                            .into_any_element(),
                        m.group.to_owned(),
                    )),
                )
                .tooltip(m.label.to_owned())
                .on_click(cx.listener(move |s, _, w, cx| {
                    let doc = &mut s.pages[i];
                    let o = &mut doc.options;
                    o.model = Some(model.clone());
                    o.harness = Some(harness.clone());
                    o.effort = preserve
                        .clone()
                        .or_else(|| doc.extra["effort"].as_str().map(|_| "default".into()));
                    doc.refresh_preparation();
                    if close {
                        s.close_model(i, w, cx)
                    } else {
                        cx.notify()
                    }
                })),
            );
        }
        let mut efforts = div();
        let automatic_effort = |selected: bool| {
            choice("auto-effort", "Automatic", selected, 0, None)
                .icon(Glyph::Sparkles)
                .on_click(cx.listener(move |s, _, w, cx| {
                    if !s.routes_model(i) {
                        s.pages[i].options.effort = Some(EFFORT_AUTOMATIC.into());
                        s.pages[i].refresh_preparation();
                    }
                    s.close_model(i, w, cx);
                }))
        };
        if auto {
            efforts = efforts.child(automatic_effort(true));
        } else if let Some(m) = current.filter(|m| !m.efforts.is_empty()) {
            efforts = efforts.child(automatic_effort(effort.is_none()));
            for (index, e) in m
                .efforts
                .iter()
                .copied()
                .filter(|e| *e != "default")
                .enumerate()
            {
                let title = effort_label(e);
                let value = e.to_owned();
                efforts = efforts.child(
                    choice(
                        ("effort-row", index),
                        title,
                        effort == Some(e),
                        match e {
                            "low" => 1,
                            "medium" => 2,
                            "high" => 3,
                            "xhigh" | "max" => 4,
                            _ => 0,
                        },
                        None,
                    )
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.pages[i].options.effort = Some(value.clone());
                        s.pages[i].refresh_preparation();
                        s.close_model(i, w, cx);
                    })),
                );
            }
        } else {
            efforts = efforts.child(div().p_2().text_xs().text_color(rgb(MUTED)).child(
                if id.is_none() {
                    "Choose a model to see its options."
                } else {
                    "Not configurable for this model"
                },
            ));
        }
        let refresh_label = if self.models_refreshing {
            "Refreshing models…"
        } else {
            "Refresh models"
        };
        let refresh_button = Button::new("refresh-models")
            .debug_selector(|| "refresh-models".into())
            .small()
            .ghost()
            .icon(style::icon(Glyph::RefreshCw, MUTED, 13.))
            .tooltip(refresh_label)
            .accessibility_label(refresh_label)
            .disabled(self.models_refreshing || self.client.is_none())
            .on_click(cx.listener(|s, _, w, cx| s.refresh_models(w, cx)));
        let refresh_note = if self.models_refreshing {
            Some(("Refreshing models…", MUTED))
        } else {
            self.models_refresh_error.map(|e| (e, hig::ORANGE))
        };
        let hint = if auto {
            Some("Auto picks the model and effort for each message.")
        } else if effort.is_none() && current.is_some_and(|m| !m.efforts.is_empty()) {
            Some(
                "Picks the effort for each message: quick for simple questions, more for hard ones.",
            )
        } else {
            effort.and_then(effort_hint)
        };
        let surface = div()
            .flex()
            .items_start()
            .child(
                column(
                    "Model",
                    if small { 184. } else { 253. },
                    models,
                    Some(refresh_button),
                )
                .when_some(refresh_note, |d, (text, color)| {
                    d.child(
                        div()
                            .debug_selector(|| "refresh-models-status".into())
                            .mx_3()
                            .mt_2()
                            .pt_2()
                            .pb_2()
                            .border_t_1()
                            .border_color(rgb(style::LINE))
                            .text_size(px(12.))
                            .text_color(rgb(color))
                            .child(text),
                    )
                }),
            )
            .child(
                column("Effort", if small { 152. } else { 199. }, efforts, None)
                    .when_some(hint, |d, h| {
                        d.child(
                            div()
                                .mx_3()
                                .mt_2()
                                .pt_3()
                                .border_t_1()
                                .border_color(rgb(style::LINE))
                                .text_size(px(12.))
                                .text_color(rgb(MUTED))
                                .child(h),
                        )
                    })
                    .border_l_1()
                    .border_color(rgb(hig::LINE)),
            );
        popup(surface)
    }
}

impl Workspace {
    pub(super) fn apply_model_command(&mut self, i: usize, name: &str, arg: &str) -> bool {
        let rows = catalog(&self.models);
        let (harness, id) = self.model_choice(i);
        if name == "model" && arg == MODEL_AUTO {
            let harness = harness.map(str::to_owned);
            let opts = &mut self.pages[i].options;
            opts.harness = harness;
            opts.model = Some(MODEL_AUTO.into());
            opts.effort = Some(EFFORT_AUTOMATIC.into());
        } else if name == "model" {
            let Some(at) = resolve(&rows, harness, Some(arg)) else {
                return false;
            };
            let model = &rows[at];
            let opts = &mut self.pages[i].options;
            opts.harness = Some(model.harness.into());
            opts.model = Some(model.id.into());
            opts.effort = None;
        } else {
            let value = if arg == "auto" { EFFORT_AUTOMATIC } else { arg };
            // Auto picks the effort with the model it routes to.
            if value != EFFORT_AUTOMATIC
                && (self.routes_model(i)
                    || !resolve(&rows, harness, id)
                        .is_some_and(|at| rows[at].efforts.contains(&value)))
            {
                return false;
            }
            self.pages[i].options.effort = Some(value.into());
        }
        self.pages[i].refresh_preparation();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_model_and_effort_stay_with_each_registered_harness() {
        let data = crate::live::chat_catalog_fixture();
        let rows = catalog(&data);
        for group in data.as_array().unwrap() {
            let harness = group["harness"].as_str().unwrap();
            let choice = &group["models"][0];
            let index = resolve(&rows, Some(harness), choice["id"].as_str()).unwrap();
            assert_eq!(rows[index].harness, harness);
            assert_eq!(serde_json::json!(rows[index].efforts), choice["efforts"]);
        }
    }

    #[test]
    fn shared_ids_resolve_in_the_selected_harness() {
        let data = serde_json::json!([
            {"available":false,"harness":"off","models":[{"id":"default"}]},
            {"available":true,"harness":"one","models":[{"id":"default","label":"Small"}]},
            {"available":true,"harness":"two","models":[{"id":"default","label":"Big","efforts":["high","xhigh"]}]}
        ]);
        let items = catalog(&data);
        assert_eq!(items.len(), 2);
        let selected = resolve(&items, Some("two"), Some("default")).unwrap();
        assert_eq!(items[selected].label, "Big");
        assert_eq!(effort_label(items[selected].efforts[1]), "Extra high");
        assert_eq!(resolve(&items, None, None), None);
    }

    #[test]
    fn catalog_omits_antigravity_orchestrator_models() {
        let data = serde_json::json!([
            {
                "available": true,
                "harness": "antigravity",
                "label": "Antigravity",
                "models": [
                    {"id": "gemini-4-neon", "label": "Gemini 4 Neon"},
                    {"id": "gemini-pro-orchestrator-neon", "label": "Orchestrator (Neon)"},
                    {"id": "gemini-pro-orchestrator", "label": "Orchestrator (Carbon)"},
                    {"id": "claude-opus-5-5", "label": "Claude Opus 5.5"}
                ]
            }
        ]);
        let ids: Vec<&str> = catalog(&data).into_iter().map(|m| m.id).collect();
        assert_eq!(ids, vec!["gemini-4-neon", "claude-opus-5-5"]);
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn picker_switches_harness_and_effort_then_returns_to_draft(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut view = None;
        let mut selection = None;
        let handle = cx.open_window(size(px(760.), px(720.)), |w, cx| {
            let ws = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(true, w, cx);
                let doc = &mut ws.pages[0];
                doc.existing = None;
                let session = doc.session.get_or_insert_with(Session::fixture);
                selection = Some(session.watch_preparation());
                ws.pages[0]
                    .editor
                    .update(cx, |s, cx| s.set_value("Unsent draft", w, cx));
                ws
            });
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let view = view.unwrap();
        let mut selection = selection.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        assert!(ui.debug_bounds("model-character-codex").is_some());
        for name in ["picker-trigger", "option-Opus 5.5", "option-Medium"] {
            if name == "option-Opus 5.5" {
                for selector in [
                    "group-character-claude-code",
                    "group-character-codex",
                    "group-character-antigravity",
                ] {
                    assert!(ui.debug_bounds(selector).is_some());
                }
            }
            let point = ui.debug_bounds(name).expect(name).center();
            ui.simulate_click(point, Default::default());
            ui.run_until_parked();
        }
        let prepared = selection.borrow_and_update().clone().unwrap();
        assert_eq!(prepared["harness"], "claude-code");
        assert_eq!(prepared["model"], "opus");
        assert_eq!(prepared["effort"], "medium");
        assert!(ui.debug_bounds("model-character-claude-code").is_some());
        cx.read(|cx| {
            let ws = view.read(cx);
            let d = &ws.pages[0];
            assert_eq!(d.options.harness.as_deref(), Some("claude-code"));
            assert_eq!(d.options.model.as_deref(), Some("opus"));
            assert_eq!(d.options.effort.as_deref(), Some("medium"));
            assert_eq!(d.editor.read(cx).value(), "Unsent draft");
            assert!(ws.model_picker.is_none());
        })
    }

    #[cfg(feature = "snapshots")]
    fn click(ui: &mut VisualTestContext, name: &'static str) {
        let point = ui.debug_bounds(name).expect(name).center();
        ui.simulate_click(point, Default::default());
        ui.run_until_parked();
    }

    /// Auto used to clear the selection, which sent nothing: a new chat got
    /// the persona's default and an existing one kept its model. Picking it
    /// now asks the server to route, and locks the effort to Automatic.
    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn picker_auto_routes_the_model_and_locks_effort_to_automatic(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut view = None;
        let mut selection = None;
        let handle = cx.open_window(size(px(760.), px(720.)), |w, cx| {
            let ws = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(true, w, cx);
                let doc = &mut ws.pages[0];
                doc.existing = None;
                let session = doc.session.get_or_insert_with(Session::fixture);
                selection = Some(session.watch_preparation());
                ws.pages[0]
                    .editor
                    .update(cx, |s, cx| s.set_value("Tell me about Dua Lipa", w, cx));
                ws
            });
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let view = view.unwrap();
        let mut selection = selection.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        click(&mut ui, "picker-trigger");
        click(&mut ui, "option-Auto");
        let prepared = selection.borrow_and_update().clone().unwrap();
        assert_eq!(prepared["model"], MODEL_AUTO);
        assert!(prepared.get("effort").is_none(), "{prepared}");
        cx.read(|cx| {
            let ws = view.read(cx);
            let d = &ws.pages[0];
            assert_eq!(d.options.model.as_deref(), Some(MODEL_AUTO));
            assert_eq!(d.options.effort.as_deref(), Some(EFFORT_AUTOMATIC));
            assert_eq!(d.editor.read(cx).value(), "Tell me about Dua Lipa");
            assert!(ws.model_picker.is_none());
        });
        click(&mut ui, "picker-trigger");
        assert!(ui.debug_bounds("option-Automatic").is_some());
        assert!(
            ui.debug_bounds("option-Medium").is_none(),
            "Auto locks the effort"
        );
        view.update(cx, |ws, _| {
            assert!(!ws.apply_model_command(0, "effort", "high"));
            assert!(ws.apply_model_command(0, "effort", "auto"));
        });
    }

    /// An existing Auto chat shows Auto; picking a model leaves Auto, and
    /// Automatic effort is a choice of its own instead of a reset button
    /// labeled with the model's default.
    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn picker_shows_a_routed_chat_as_auto_and_offers_automatic_effort(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut view = None;
        let handle = cx.open_window(size(px(760.), px(720.)), |w, cx| {
            let ws = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(true, w, cx);
                ws.pages[0].extra = serde_json::json!({
                    "auto_model": true, "harness": "claude-code", "model": "opus", "effort": "high"
                });
                ws
            });
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let view = view.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        cx.read(|cx| assert!(view.read(cx).routes_model(0)));
        click(&mut ui, "picker-trigger");
        assert!(ui.debug_bounds("option-Medium").is_none());
        click(&mut ui, "option-Opus 5.5");
        cx.read(|cx| {
            let ws = view.read(cx);
            assert!(!ws.routes_model(0));
            assert_eq!(ws.pages[0].options.model.as_deref(), Some("opus"));
        });
        assert!(ui.debug_bounds("option-Medium").is_some());
        click(&mut ui, "option-Automatic");
        cx.read(|cx| {
            let ws = view.read(cx);
            assert_eq!(
                ws.pages[0].options.effort.as_deref(),
                Some(EFFORT_AUTOMATIC)
            );
            assert!(ws.model_picker.is_none());
        });
        view.update(cx, |ws, _| {
            assert!(ws.apply_model_command(0, "model", MODEL_AUTO));
            assert!(ws.routes_model(0));
        });
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn picker_refresh_button_reloads_models_and_preserves_draft(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let refreshed_catalog = serde_json::json!([
            {
                "harness": "antigravity",
                "label": "Antigravity",
                "available": true,
                "models": [
                    {"id": "gemini-4-neon", "label": "Gemini 4 Neon", "default": true, "efforts": ["low", "medium", "high"]},
                    {"id": "gemini-helium", "label": "Gemini Helium", "default": false, "efforts": ["low", "medium", "high", "xhigh"]}
                ]
            }
        ]);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = calls.clone();
        let mut view = None;
        let handle = cx.open_window(size(px(760.), px(720.)), |w, cx| {
            let ws = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(true, w, cx);
                ws.pages[0]
                    .editor
                    .update(cx, |s, cx| s.set_value("Keep my draft", w, cx));
                let updated = refreshed_catalog.clone();
                let seen = seen.clone();
                ws.client = Some(crate::live::settings_fixture(
                    cx,
                    move |method, path, _| match (method, path) {
                        (Method::POST, "/api/v1/chat-models/refresh") => {
                            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            updated.clone()
                        }
                        _ => panic!("Unexpected request to {path}"),
                    },
                ));
                ws
            });
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let view = view.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();

        let trigger = ui.debug_bounds("picker-trigger").unwrap().center();
        ui.simulate_click(trigger, Default::default());
        ui.run_until_parked();
        assert!(ui.debug_bounds("option-Gemini Helium").is_none());

        let refresh = ui
            .debug_bounds("refresh-models")
            .expect("refresh-models")
            .center();
        ui.simulate_click(refresh, Default::default());
        ui.run_until_parked();

        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(ui.debug_bounds("option-Gemini Helium").is_some());
        cx.read(|cx| {
            let ws = view.read(cx);
            assert!(!ws.models_refreshing);
            assert!(ws.models_refresh_error.is_none());
            assert_eq!(ws.pages[0].editor.read(cx).value(), "Keep my draft");
        });
    }
}
