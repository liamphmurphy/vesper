//! Fullscreen borrows the inline card's exact version, drawing and review draft.
use super::*;
use gpui_kit_assets::IconName as Glyph;

fn version_name(v: &Value) -> String {
    let label = v["label"].as_str().unwrap_or_default().trim();
    let number = label.strip_prefix(['v', 'V']).unwrap_or(label);
    if number.parse::<u64>().is_ok() {
        format!("Version {number}")
    } else if !label.is_empty() {
        label.into()
    } else if let Some(seq) = v["seq"].as_u64() {
        format!("Version {seq}")
    } else {
        "Versions".into()
    }
}

fn details(title: String, note: String, index: usize) -> PopupMenuItem {
    let name = format!("{title} {note}");
    PopupMenuItem::element(move |_, _| {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .py_1()
            .debug_selector(move || format!("mockup-detail-{index}"))
            .child(div().font_weight(FontWeight::MEDIUM).child(title.clone()))
            .when(!note.is_empty(), |row| {
                row.child(div().text_sm().text_color(rgb(MUTED)).child(note.clone()))
            })
    })
    .accessibility_label(name)
}

impl Review {
    pub(super) fn version_menu(
        &self,
        state: &Entity<Self>,
        compact: bool,
    ) -> impl IntoElement + use<> {
        let name = self
            .version(&self.shown)
            .map(version_name)
            .unwrap_or_else(|| "Versions".into());
        let target = state.clone();
        let tip = format!("{} · {name} · Version history", self.title);
        Button::new("mockup-versions")
            .debug_selector(|| "mockup-versions".into())
            .small()
            .ghost()
            .text_color(rgb(MUTED))
            .accessibility_label(tip.clone())
            .tooltip(tip)
            .when(compact, |b| b.icon(Glyph::Layers).size(px(34.)))
            .when(!compact, |b| {
                b.label(name).max_w(rems(10.)).dropdown_caret(true)
            })
            .dropdown_menu(move |menu, w, cx| {
                let s = target.read(cx);
                let width = (w.viewport_size().width - px(32.)).min(px(380.));
                let mut menu = menu.min_w(width).max_w(width).scrollable(true);
                for (index, v) in s.versions().into_iter().enumerate() {
                    let id = v["id"].as_str().unwrap_or_default().to_string();
                    let note = [v["note"].as_str(), v["review"]["note"].as_str()]
                        .into_iter()
                        .flatten()
                        .map(str::trim)
                        .filter(|line| !line.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n");
                    menu = menu.item(
                        details(version_name(v), note, index)
                            .checked(id == s.shown)
                            .on_click(Self::action(&target, move |s, w, cx| {
                                s.show(id.clone(), w, cx)
                            })),
                    );
                }
                menu
            })
    }

    fn review_controls(&self, state: &Entity<Self>, compact: bool) -> Div {
        let controls = div().flex().flex_none().items_center().gap(px(6.));
        let Some(v) = self.version(&self.shown) else {
            return controls;
        };
        let (status, text, superseded) = self.status(v);
        if !compact
            && self.reviewable().is_some()
            && status != EmMockupReview::Approved
            && !self.requesting
        {
            return controls
                .child(
                    Button::new("changes")
                        .small()
                        .ghost()
                        .label("Request changes")
                        .debug_selector(|| "mockup-changes".into())
                        .disabled(self.busy)
                        .on_click(Self::action(state, Self::start_request)),
                )
                .child(
                    Button::new("approve")
                        .small()
                        .primary()
                        .label("Approve")
                        .debug_selector(|| "mockup-approve".into())
                        .disabled(self.busy)
                        .on_click(Self::action(state, |s, w, cx| s.send(false, w, cx))),
                );
        }
        let (icon, ink) = match status {
            EmMockupReview::Approved => (Glyph::CircleCheck, style::GREEN),
            EmMockupReview::ChangesRequested => (Glyph::MessageSquare, style::ORANGE),
            EmMockupReview::Pending => (Glyph::Clock, MUTED),
        };
        let label = if superseded {
            "Superseded".to_owned()
        } else {
            em_mockup_review_pill(status).label
        };
        let target = state.clone();
        let review =
            Button::new("mockup-review")
                .debug_selector(|| "mockup-review".into())
                .small()
                .ghost()
                .icon(style::icon(icon, ink, 18.))
                .accessibility_label(text.clone())
                .tooltip(text)
                .when(compact, |b| b.size(px(34.)))
                .when(!compact, |b| b.label(label).dropdown_caret(true))
                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, w, cx| {
                    let s = target.read(cx);
                    let Some(v) = s.version(&s.shown) else {
                        return menu;
                    };
                    let width = (w.viewport_size().width - px(32.)).min(px(320.));
                    let mut menu = menu.scrollable(true).min_w(width).max_w(width);
                    if let Some(review) = s.reviewable() {
                        if review != EmMockupReview::Approved && !s.requesting {
                            menu =
                                menu.item(PopupMenuItem::new("Approve").disabled(s.busy).on_click(
                                    Self::action(&target, |s, w, cx| s.send(false, w, cx)),
                                ));
                        }
                        menu = menu.item(
                            PopupMenuItem::new("Request changes")
                                .disabled(s.busy)
                                .on_click(Self::action(&target, Self::start_request)),
                        );
                    } else if let Some(original) = s
                        .version(&s.card.version_id)
                        .filter(|_| s.shown != s.card.version_id)
                    {
                        menu = menu.item(
                            PopupMenuItem::new(format!("Back to {}", version_name(original)))
                                .on_click(Self::action(&target, |s, w, cx| {
                                    s.show(s.card.version_id.clone(), w, cx)
                                })),
                        );
                    }
                    let note = v["review"]["note"].as_str().unwrap_or_default().to_owned();
                    menu = menu.item(details(s.status(v).1, note, 0).disabled(true));
                    for (i, pin) in v["review"]["pins"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .enumerate()
                    {
                        if let Some(text) = pin["text"].as_str() {
                            menu = menu.item(
                                details(format!("Comment {}", i + 1), text.into(), i + 1)
                                    .disabled(true),
                            );
                        }
                    }
                    menu
                });
        controls.child(review)
    }

    fn feedback(
        &self,
        state: &Entity<Self>,
        viewer: &viewer::Viewer,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let mut panel = div()
            .id("mockup-feedback")
            .absolute()
            .right(px(12.))
            .top(px(12.))
            .w((viewer.size.width - px(24.)).min(px(460.)))
            .max_h((viewer.size.height - px(viewer::TOOLBAR_HEIGHT + 24.)).max(px(1.)))
            .bg(rgb(SURFACE))
            .rounded(px(10.))
            .shadow_lg()
            .border_1()
            .border_color(rgb(BORDER))
            .overflow_y_scroll()
            .occlude()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .text_sm();
        if let Some(error) = self.error {
            panel = panel
                .child(div().text_color(rgb(style::RED)).child(error))
                .child(
                    Button::new("mockup-retry")
                        .small()
                        .label("Refresh")
                        .debug_selector(|| "mockup-retry".into())
                        .on_click(Self::action(state, |s, w, cx| s.load(None, w, cx))),
                );
        } else if self.busy {
            panel = panel.child("Loading…");
        }
        if self.requesting && self.reviewable().is_some() {
            let cancel = viewer.clone();
            let submit = viewer.clone();
            let valid = em_mockup_can_send(true, self.note.read(cx).value().trim().to_owned());
            panel = panel
                .child(Input::new(&self.note))
                .child(muted("Submitting a review may resume waiting runs.".into()))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .justify_end()
                        .child(
                            Button::new("cancel")
                                .small()
                                .ghost()
                                .label("Cancel")
                                .debug_selector(|| "mockup-cancel".into())
                                .disabled(self.busy)
                                .on_click(Self::action(state, move |s, w, cx| {
                                    s.requesting = false;
                                    cancel.focus(w, cx)
                                })),
                        )
                        .child(
                            Button::new("submit")
                                .small()
                                .primary()
                                .label("Send request")
                                .debug_selector(|| "mockup-submit".into())
                                .disabled(self.busy || !valid)
                                .on_click(Self::action(state, move |s, w, cx| {
                                    submit.focus(w, cx);
                                    s.send(true, w, cx)
                                })),
                        ),
                );
        }
        panel
    }

    pub(super) fn fullscreen(
        &self,
        state: &Entity<Self>,
        viewer: &viewer::Viewer,
        w: &Window,
        cx: &App,
    ) -> Div {
        let width = f32::from(viewer.size.width);
        let height = (f32::from(viewer.size.height) - viewer::TOOLBAR_HEIGHT).max(1.);
        let scale = f32::from(w.rem_size()) / 16.;
        let available = (width - viewer::TOOLBAR_LEFT) / scale;
        let compact = available < 610.;
        let small = available < 460.;
        let centered = available >= 850.;
        let drawing = self.images.get(&self.shown);
        let fit = drawing.map_or(1., |d| {
            (width - 38.).min((height - 38.) * d.ratio).max(1.) / d.width
        });
        let title = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(15. / 16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .debug_selector(|| "mockup-title".into())
                    .child(self.title.clone()),
            )
            .child(self.version_menu(state, compact));
        let zoom = state.clone();
        let toolbar = viewer::toolbar()
            .child(title)
            .when(drawing.is_some(), |bar| {
                bar.child(viewer::zoom_menu(
                    self.zoom,
                    fit,
                    small,
                    move |value, w, cx| {
                        zoom.update(cx, |s, _| s.zoom = value);
                        w.refresh();
                    },
                ))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .when(centered, |d| d.flex_1().ml(px(viewer::TOOLBAR_LEFT - 10.)))
                    .child(self.review_controls(state, compact))
                    .child(viewer::exit_controls(viewer, self.more(state))),
            );
        // Fade the backdrop to the sidebar role at the edges. The drawing
        // itself is never tinted, including in light and high contrast themes.
        let mut stage = div()
            .w_full()
            .h(px(height))
            .relative()
            .bg(rgb(style::CHROME));
        for left in [true, false] {
            stage = stage.child(
                div()
                    .absolute()
                    .top_0()
                    .h_full()
                    .w(relative(0.5))
                    .when(left, |d| d.left_0())
                    .when(!left, |d| d.right_0())
                    .bg(linear_gradient(
                        if left { 90. } else { 270. },
                        linear_color_stop(rgb(SIDE), 0.),
                        linear_color_stop(rgb(style::CHROME), 1.),
                    )),
            );
        }
        if let Some(drawing) = drawing {
            let ratio = if self.zoom == 0. { fit } else { self.zoom };
            let x = drawing.width * ratio;
            let y = x / drawing.ratio;
            let sheet = self
                .sheet(drawing)
                .w(px(x))
                .h(px(y))
                .rounded(px(10.))
                .shadow_xl()
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(10.))
                        .border_1()
                        .border_color(rgb(TEXT).opacity(0.12)),
                );
            stage = stage.child(style::contain_scroll(
                "scroll-mockup-preview",
                div()
                    .id("mockup-preview")
                    .size_full()
                    .overflow_scroll()
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .w(px(width.max(x + 38.)))
                            .h(px(height.max(y + 38.)))
                            .child(sheet),
                    ),
            ));
        } else {
            stage = stage.child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(if self.busy {
                        "Loading mockup…"
                    } else {
                        "Preview unavailable"
                    }),
            );
        }
        if self.error.is_some() || self.busy || (self.requesting && self.reviewable().is_some()) {
            stage = stage.child(self.feedback(state, viewer, cx));
        }
        let target = state.clone();
        viewer.wrap_toolbar_keys(toolbar, stage, cx, move |key, w, cx| {
            let s = target.read(cx);
            if s.requesting || s.busy {
                return;
            }
            match key {
                "-" | "+" | "=" | "0" | "1" => {
                    let value = match key {
                        "0" => 0.,
                        "1" => 1.,
                        "-" => viewer::zoom_step(s.zoom, fit, 0.8),
                        _ => viewer::zoom_step(s.zoom, fit, 1.25),
                    };
                    target.update(cx, |s, _| s.zoom = value);
                }
                "left" | "right" => {
                    let versions = s.versions();
                    let Some(i) = versions.iter().position(|v| v["id"] == s.shown) else {
                        return;
                    };
                    let next = if key == "left" {
                        i.saturating_sub(1)
                    } else {
                        i + 1
                    };
                    if let Some(id) = versions
                        .get(next)
                        .and_then(|v| v["id"].as_str())
                        .map(str::to_owned)
                    {
                        target.update(cx, |s, cx| s.show(id, w, cx));
                    }
                }
                _ => return,
            }
            cx.stop_propagation();
            w.refresh();
        })
    }
}

#[cfg(all(test, feature = "snapshots"))]
mod tests {
    use super::*;
    use serde_json::json;

    const ARTIFACT: &str = "12345678-1234-4012-8111-123456789012";
    const CURRENT: &str = "22222222-1234-4012-8111-123456789012";

    fn click(ui: &mut VisualTestContext, key: &'static str) {
        let b = ui
            .debug_bounds(key)
            .unwrap_or_else(|| panic!("missing {key}"));
        ui.simulate_click(b.center(), Default::default());
        ui.run_until_parked();
    }

    fn open(
        cx: &mut TestAppContext,
        status: &str,
    ) -> (VisualTestContext, async_channel::Receiver<(String, Value)>) {
        cx.update(gpui_component::init);
        let mut requests = None;
        let data = json!({
            "type":"mockup","id":ARTIFACT,"title":"Vesper Chat · Gallery, stats and timeline",
            "current_version":{"id":CURRENT,"label":"v2"},
            "versions":[
                {"id":CURRENT,"label":"v2","seq":2,"note":"Updated timeline",
                    "review":{"state":status,"pins":[{"x":0.5,"y":0.5,"text":"Look here"}]}},
                {"id":"11111111-1234-4012-8111-123456789012","label":"v1","seq":1,"note":"Original"}
            ]
        });
        let handle = cx.open_window(size(px(1504.), px(938.)), |w, cx| {
            let mut reads = 0;
            let fail_once = status == "approved";
            let (client, rx) =
                crate::live::review_fixture_with_image_size(cx, 320, 265, move |_| {
                    reads += 1;
                    if fail_once && reads == 2 {
                        Value::Null
                    } else {
                        data.clone()
                    }
                });
            requests = Some(rx);
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                let card = json!({"artifact_id":ARTIFACT,"version_id":CURRENT});
                ws.pages[0].page.messages[1].body =
                    format!("Review this\n\n~~~mockup\n{card}\n~~~");
                ws.client = Some(client);
                ws
            });
            gpui_component::Root::new(view, w, cx)
        });
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        click(&mut ui, "card-fullscreen");
        (ui, requests.unwrap())
    }

    #[gpui::test]
    fn fitted_mockup_keeps_toolbar_pins_and_keyboard_at_compact_widths(cx: &mut TestAppContext) {
        let (mut ui, requests) = open(cx, "pending");
        let toolbar = ui.debug_bounds("viewer-toolbar").unwrap();
        assert_eq!(toolbar.size, size(px(1504.), px(52.)));
        assert!(ui.debug_bounds("mockup-title").unwrap().left() >= px(viewer::TOOLBAR_LEFT));
        let sheet = ui.debug_bounds("mockup-sheet").unwrap();
        assert_eq!(sheet.size, size(px(1024.), px(848.)));
        assert!((sheet.top() - px(71.)).abs() <= px(0.5));
        assert_eq!(
            ui.debug_bounds("mockup-pin-0").unwrap().center(),
            sheet.center()
        );
        click(&mut ui, "viewer-zoom-in");
        assert!(ui.debug_bounds("mockup-sheet").unwrap().size.width > sheet.size.width);
        assert_eq!(ui.debug_bounds("viewer-toolbar").unwrap(), toolbar);
        click(&mut ui, "mockup-versions");
        click(&mut ui, "mockup-detail-0");
        assert!(ui.debug_bounds("mockup-pin-0").is_none());
        assert!(ui.debug_bounds("mockup-approve").is_none());
        ui.simulate_keystrokes("right");
        ui.run_until_parked();
        assert!(ui.debug_bounds("mockup-approve").is_some());
        ui.simulate_resize(size(px(760.), px(720.)));
        ui.run_until_parked();
        assert!(
            ui.debug_bounds("mockup-approve").unwrap().right()
                <= ui.debug_bounds("card-more").unwrap().left()
        );
        assert!(
            ui.debug_bounds("viewer-zoom").unwrap().right()
                <= ui.debug_bounds("mockup-changes").unwrap().left()
        );
        ui.simulate_resize(size(px(390.), px(680.)));
        ui.run_until_parked();
        let mut left = px(viewer::TOOLBAR_LEFT);
        for key in [
            "mockup-versions",
            "viewer-zoom",
            "mockup-review",
            "card-more",
            "card-fullscreen",
        ] {
            let bounds = ui
                .debug_bounds(key)
                .unwrap_or_else(|| panic!("missing {key}"));
            assert!(
                bounds.left() >= left && bounds.right() <= px(390.),
                "{key} {bounds:?}"
            );
            left = bounds.right();
        }
        ui.simulate_keystrokes("escape");
        ui.run_until_parked();
        assert!(ui.debug_bounds("card-overlay").is_none());
        assert!(requests.is_empty());
    }

    #[gpui::test]
    fn approved_mockup_can_request_changes_without_leaving_fullscreen(cx: &mut TestAppContext) {
        let (mut ui, requests) = open(cx, "approved");
        assert!(ui.debug_bounds("mockup-approve").is_none());
        click(&mut ui, "viewer-zoom");
        ui.simulate_keystrokes("escape");
        ui.run_until_parked();
        assert!(ui.debug_bounds("card-overlay").is_some());
        click(&mut ui, "mockup-review");
        ui.simulate_keystrokes("down enter");
        ui.run_until_parked();
        click(&mut ui, "mockup-submit");
        assert!(requests.is_empty());
        ui.simulate_input("Adjust the spacing");
        ui.run_until_parked();
        click(&mut ui, "mockup-submit");
        // The first preflight lost the artifact. Refreshing keeps the draft
        // and requires another explicit submission.
        assert!(requests.is_empty());
        click(&mut ui, "mockup-retry");
        assert!(requests.is_empty());
        click(&mut ui, "mockup-submit");
        let (path, body) = requests.try_recv().unwrap();
        assert_eq!(
            path,
            format!("/api/v1/artifacts/{ARTIFACT}/versions/{CURRENT}/review")
        );
        assert_eq!(
            body,
            json!({"decision":"changes_requested","note":"Adjust the spacing"})
        );
        assert!(ui.debug_bounds("card-overlay").is_some());
        click(&mut ui, "card-fullscreen");
        assert!(ui.debug_bounds("card-overlay").is_none());
    }
}
