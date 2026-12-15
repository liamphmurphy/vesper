//! One selection, backed by the server's model catalog. Some harnesses share IDs.
use super::*;
use gpui_component::popover::Popover;
use vesper_client_chat::chat::composer_modes::cc_chat_picker_effort_label;

struct Model<'a> {
    id: &'a str,
    label: &'a str,
    harness: &'a str,
    group: &'a str,
    efforts: Vec<&'a str>,
    default: Option<&'a str>,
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
            rows.push(Model {
                id,
                harness,
                label: m["label"].as_str().unwrap_or(id),
                group: group["label"].as_str().unwrap_or(harness),
                efforts: m["efforts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect(),
                default: m["default_effort"].as_str(),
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
fn option(id: impl Into<ElementId>, label: impl Into<SharedString>, selected: bool) -> Button {
    let label = label.into();
    Button::new(id)
        .small()
        .ghost()
        .h(px(26.))
        .w_full()
        .justify_start()
        .accessibility_label(label.clone())
        .when(selected, |v| v.bg(rgb(0x243d58)).text_color(rgb(0x92c7ff)))
        .child(
            div()
                .debug_selector({
                    let text = label.clone();
                    move || format!("option-{text}")
                })
                .flex_1()
                .min_w_0()
                .truncate()
                .child(label),
        )
        .when(selected, |v| {
            v.child(Icon::new(IconName::Check).size(px(13.)))
        })
}
fn column(title: &'static str, width: f32, rows: Div) -> Div {
    div()
        .w(px(width))
        .flex()
        .flex_col()
        .child(
            div()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(rgb(BORDER))
                .text_xs()
                .text_color(rgb(MUTED))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(rows.id(title).p_1().max_h(px(320.)).overflow_y_scroll())
}
impl Workspace {
    fn close_model(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        self.model_picker = None;
        self.pages[i].editor.update(cx, |s, cx| s.focus(w, cx));
        cx.notify()
    }
    pub(super) fn model_button(&self, i: usize, small: bool, cx: &Context<Self>) -> Popover {
        let d = &self.pages[i];
        let opts = &d.options;
        let rows = catalog(&self.models);
        let id = opts.model.as_deref().or(d.current_model.as_deref());
        let prefer = opts
            .harness
            .as_deref()
            .or(d.extra["harness"].as_str())
            .or(d.current_harness.as_deref());
        let selected = resolve(&rows, prefer, id);
        let current = selected.map(|index| &rows[index]);
        let effort = opts
            .effort
            .as_deref()
            .or(d.extra["effort"].as_str())
            .filter(|e| *e != "default" && current.is_none_or(|m| m.efforts.contains(e)));
        let label = current.map(|m| m.label).or(id).unwrap_or("Auto");
        let caption = effort.map_or_else(
            || label.to_owned(),
            |e| format!("{label} · {}", effort_label(e)),
        );
        let trigger = Button::new("choose-model")
            .debug_selector(|| "picker-trigger".into())
            .small()
            .ghost()
            .accessibility_label(format!("Model and reasoning effort · {caption}"))
            .tooltip(caption.clone())
            .child(
                div()
                    .max_w(px(if small { 184. } else { 282. }))
                    .truncate()
                    .text_color(rgb(MUTED))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(caption),
            )
            .child(
                Icon::new(IconName::ChevronDown)
                    .size(px(12.))
                    .text_color(rgb(MUTED)),
            )
            .disabled(rows.is_empty());
        let open = self.model_picker == Some(i);
        let popup = Popover::new(("model-effort", i))
            .anchor(Anchor::BottomRight)
            .trigger(trigger)
            .open(open)
            .on_open_change(cx.listener(move |s, flag: &bool, _, cx| {
                s.model_picker = flag.then_some(i);
                cx.notify()
            }));
        if !open {
            return popup;
        }
        let mut models = div().child(
            option("auto-model", "Auto (default)", id.is_none()).on_click(cx.listener(
                move |s, _, _, cx| {
                    let o = &mut s.pages[i].options;
                    o.harness = None;
                    o.model = None;
                    o.effort = None;
                    cx.notify()
                },
            )),
        );
        let mut previous = None;
        for (index, m) in rows.iter().enumerate() {
            if Some(m.harness) != previous {
                previous = Some(m.harness);
                models = models.child(
                    div()
                        .px_2()
                        .pt_2()
                        .pb_1()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(m.group.to_owned()),
                );
            }
            let model = m.id.to_owned();
            let harness = m.harness.to_owned();
            let preserve = effort.filter(|e| m.efforts.contains(e)).map(str::to_owned);
            let close = m.efforts.is_empty();
            models = models.child(
                option(
                    ("model-row", index),
                    m.label.to_owned(),
                    selected == Some(index),
                )
                .on_click(cx.listener(move |s, _, w, cx| {
                    let doc = &mut s.pages[i];
                    let o = &mut doc.options;
                    o.model = Some(model.clone());
                    o.harness = Some(harness.clone());
                    o.effort = preserve
                        .clone()
                        .or_else(|| doc.extra["effort"].as_str().map(|_| "default".into()));
                    if close {
                        s.close_model(i, w, cx)
                    } else {
                        cx.notify()
                    }
                })),
            );
        }
        let mut efforts = div();
        if let Some(m) = current.filter(|m| !m.efforts.is_empty()) {
            for (index, e) in std::iter::once("default")
                .chain(m.efforts.iter().copied())
                .enumerate()
            {
                let title = if index == 0 {
                    m.default.map_or_else(
                        || "Default".into(),
                        |v| format!("Default · {}", effort_label(v)),
                    )
                } else {
                    effort_label(e)
                };
                let value = e.to_owned();
                efforts = efforts.child(
                    option(
                        ("effort-row", index),
                        title,
                        effort.unwrap_or("default") == e,
                    )
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.pages[i].options.effort = Some(value.clone());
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
        popup.child(
            div()
                .flex()
                .items_start()
                .child(column("Model", 224., models))
                .child(
                    column("Reasoning effort", 160., efforts)
                        .border_l_1()
                        .border_color(rgb(BORDER)),
                ),
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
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

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn picker_switches_harness_and_effort_then_returns_to_draft(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut view = None;
        let handle = cx.open_window(size(px(760.), px(720.)), |w, cx| {
            let ws = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(true, w, cx);
                ws.pages[0]
                    .editor
                    .update(cx, |s, cx| s.set_value("Unsent draft", w, cx));
                ws
            });
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let view = view.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        for name in ["picker-trigger", "option-Opus 5.5", "option-Medium"] {
            let point = ui.debug_bounds(name).expect(name).center();
            ui.simulate_click(point, Default::default());
            ui.run_until_parked();
        }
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
}
