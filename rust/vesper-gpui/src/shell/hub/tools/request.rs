use super::*;

pub(super) fn visible(tab: usize, name: &str) -> bool {
    match name {
        "URL" | "Method" => false,
        "Parameters" => tab == 0,
        "Headers" => tab == 1,
        "Body" | "Body mode" | "Form data" => tab == 3,
        "Timeout · ms" | "Follow redirects" | "Name" => tab == 4,
        _ => tab == 2,
    }
}

impl Workspace {
    pub(super) fn request_header(&self, f: &Form, cx: &Cx) -> Div {
        let saved = f.title == "Saved request";
        let name = f.line("Name", cx);
        let mut d = stack().p_5().gap_3().child(
            row()
                .flex_wrap()
                .child(
                    title_text(if name.is_empty() {
                        f.title.clone()
                    } else {
                        name
                    })
                    .flex_1()
                    .min_w(px(140.)),
                )
                .child(meta(self.http_draft_target(&f.line("URL", cx))))
                .child(
                    link(
                        "close-form",
                        if saved { "Discard edits" } else { "Cancel" },
                        cx,
                        |s, _, _| s.hub.tools.form = None,
                    )
                    .disabled(self.hub.busy),
                )
                .child(
                    link("save-form", "Save", cx, Self::submit_form)
                        .when(!saved, |v| v.primary())
                        .disabled(self.hub.busy),
                ),
        );
        let mut address = row().flex_wrap();
        for (key, e) in &f.fields {
            let Editor::Line(input) = e else { continue };
            if *key == "Method" {
                let method = input.clone();
                address = address.child(model_picker(
                    "http-method".into(),
                    "Method".into(),
                    &f.line(key, cx),
                    ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"]
                        .map(|v| (v.into(), v.into()))
                        .to_vec(),
                    self.hub.busy,
                    cx,
                    move |_, value, w, cx| method.update(cx, |i, cx| i.set_value(value, w, cx)),
                ));
            } else if *key == "URL" {
                address = address.child(
                    div()
                        .flex_1()
                        .min_w(px(180.))
                        .child(Input::new(input).aria_label("URL").disabled(self.hub.busy)),
                );
            }
        }
        if saved {
            address = address.child(
                link("send-draft", "Send without saving", cx, |s, w, cx| {
                    s.submit_as(true, w, cx)
                })
                .primary()
                .disabled(self.hub.busy),
            )
        }
        d = d.child(address);
        let mut tabs = strip();
        for (index, text) in ["Parameters", "Headers", "Auth", "Body", "Options"]
            .iter()
            .enumerate()
        {
            let caption = f
                .fields
                .iter()
                .find_map(|(name, e)| match e {
                    Editor::Pairs(rows) if name == text => Some(format!(
                        "{text}   {} of {}",
                        rows.iter().filter(|r| r.enabled).count(),
                        rows.len()
                    )),
                    _ => None,
                })
                .unwrap_or_else(|| text.to_string());
            tabs = tabs.child(
                strip_tab(("request-tab", index), caption, index == f.request_tab).on_click(
                    cx.listener(move |s, _, _, cx| {
                        if let Some(form) = &mut s.hub.tools.form {
                            form.request_tab = index
                        }
                        cx.notify()
                    }),
                ),
            );
        }
        if f.request_tab == 3 {
            tabs = tabs.child(
                link("format-body", "Format JSON", cx, |s, w, cx| {
                    if let Some(f) = &mut s.hub.tools.form
                        && let Some((_, Editor::Area(i))) =
                            f.fields.iter().find(|(name, _)| *name == "Body")
                    {
                        match serde_json::from_str::<Value>(&i.read(cx).value()) {
                            Ok(v) => {
                                i.update(cx, |e, cx| e.set_value(format!("{v:#}"), w, cx));
                                f.error = None
                            }
                            Err(_) => f.error = Some("Body must be valid JSON to format.".into()),
                        }
                    }
                })
                .disabled(self.hub.busy),
            );
        }
        d.child(tabs)
    }
    fn request_rows(&mut self, idx: usize) -> Option<&mut Vec<Pair>> {
        match &mut self.hub.tools.form.as_mut()?.fields.get_mut(idx)?.1 {
            Editor::Pairs(items) => Some(items),
            _ => None,
        }
    }
    pub(super) fn pair_rows(
        &self,
        idx: usize,
        name: &'static str,
        entries: &[Pair],
        cx: &Cx,
    ) -> Div {
        let mut d = stack().gap_2().child(
            row()
                .child(meta("Use").w(px(50.)))
                .child(meta(name).flex_1())
                .child(meta("Value").flex_1())
                .child(
                    link(("add-row", idx), "+ Add row", cx, move |s, w, cx| {
                        if let Some(items) = s.request_rows(idx) {
                            items.push(Pair::new(json!({}), w, cx))
                        }
                    })
                    .disabled(self.hub.busy),
                ),
        );
        for (j, p) in entries.iter().enumerate() {
            d = d.child(rule()).child(
                row()
                    .flex_wrap()
                    .child(
                        link(
                            format!("enabled-{idx}-{j}"),
                            if p.enabled { "✓" } else { "□" },
                            cx,
                            move |s, _, _| {
                                if let Some(p) = s.request_rows(idx).and_then(|r| r.get_mut(j)) {
                                    p.enabled = !p.enabled
                                }
                            },
                        )
                        .accessibility_label(format!(
                            "{name} row {} {}",
                            j + 1,
                            if p.enabled { "enabled" } else { "disabled" }
                        ))
                        .w(px(50.))
                        .when(p.enabled, |b| b.text_color(rgb(BLUE)))
                        .disabled(self.hub.busy),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(120.))
                            .child(Input::new(&p.key).aria_label("Key").disabled(self.hub.busy)),
                    )
                    .child(
                        div().flex_1().min_w(px(120.)).child(
                            Input::new(&p.value)
                                .aria_label("Value")
                                .disabled(self.hub.busy),
                        ),
                    )
                    .child(
                        link(format!("remove-{idx}-{j}"), "×", cx, move |s, _, _| {
                            if let Some(items) = s.request_rows(idx)
                                && j < items.len()
                            {
                                items.remove(j);
                            }
                        })
                        .accessibility_label(format!("Remove row {}", j + 1))
                        .disabled(self.hub.busy),
                    ),
            );
        }
        d
    }
}
