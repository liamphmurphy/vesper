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
        let changed = f.fields.iter().any(|(key, editor)| {
            let Some(initial) = f.initial_request.get(key) else {
                return false;
            };
            match editor {
                Editor::Line(i) => i.read(cx).value().as_ref() != initial.as_str(),
                Editor::Area(i) => i.read(cx).value().as_ref() != initial.as_str(),
                Editor::Pairs(rows) => {
                    rows.iter().map(|r| r.read(cx)).collect::<Vec<_>>()
                        != serde_json::from_str::<Vec<Value>>(initial).unwrap_or_default()
                }
            }
        });
        let bundle = self.hub.data("Collection");
        let env = f
            .request_environment
            .as_deref()
            .unwrap_or_else(|| field(&bundle["workspace"], "active_environment_id"));
        let options = array(bundle, "environments")
            .iter()
            .map(|e| (string(e, "id"), string(e, "name")))
            .collect::<Vec<_>>();
        let target = self.http_draft_target(&f.line("URL", cx), f.request_environment.as_deref());
        let mut d = stack().gap_3().child(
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
                .when(changed, |r| {
                    r.child(meta("•  Unsaved edits").text_color(rgb(GOLD)))
                })
                .when(saved && !options.is_empty(), |r| {
                    r.child(model_picker(
                        "request-environment".into(),
                        "Draft environment".into(),
                        if env.is_empty() {
                            "No environment"
                        } else {
                            env
                        },
                        options,
                        self.hub.busy,
                        cx,
                        |s, id, _, cx| {
                            if let Some(f) = &mut s.hub.tools.form {
                                f.request_environment = Some(id)
                            }
                            cx.notify()
                        },
                    ))
                })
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
        d = d.child(meta(target).max_w_full().truncate()).child(address);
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
        if let Some((idx, (name, _))) = f
            .fields
            .iter()
            .enumerate()
            .find(|(_, (n, e))| visible(f.request_tab, n) && matches!(e, Editor::Pairs(_)))
        {
            let key = *name;
            tabs = tabs.child(div().flex_1()).child(
                link("edit-pairs", "Edit as text", cx, move |s, w, cx| {
                    s.edit_pairs(idx, key, w, cx)
                })
                .text_color(rgb(BLUE))
                .disabled(self.hub.busy),
            );
        }
        d.child(tabs)
    }
    fn edit_pairs(&mut self, idx: usize, name: &'static str, w: &mut Window, cx: &mut Cx) {
        let Some(rows) = self.request_rows(idx) else {
            return;
        };
        let original = rows.iter().map(|r| r.read(cx)).collect::<Vec<_>>();
        let content = editable_rows(&original);
        self.show_sheet(
            Sheet::new(
                name,
                "Edit the JSON rows. Keep each masked value with its original key.",
            )
            .area("Rows", format!("{content:#}"), w, cx)
            .action("Apply", move |s, vals, w, cx| {
                let edited = restore_rows(&vals[0], &original)?;
                let rows = s.request_rows(idx).ok_or("Draft closed.")?;
                if rows.iter().map(|r| r.read(cx)).collect::<Vec<_>>() != original {
                    return Err("Draft changed. Reopen the editor.".into());
                }
                *rows = edited.into_iter().map(|r| Pair::new(r, w, cx)).collect();
                s.close_sheet(cx);
                Ok(())
            }),
            w,
            cx,
        );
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
                .flex_wrap()
                .child(meta("Use").w(px(50.)))
                .child(meta(if name == "Headers" { "Header" } else { "Key" }).flex_1())
                .child(meta("Value").flex_1())
                .child(
                    link(
                        ("add-row", idx),
                        if name == "Headers" {
                            "+ Add header"
                        } else {
                            "+ Add row"
                        },
                        cx,
                        move |s, w, cx| {
                            if let Some(items) = s.request_rows(idx) {
                                items.push(Pair::new(json!({}), w, cx))
                            }
                        },
                    )
                    .disabled(self.hub.busy),
                ),
        );
        for (j, p) in entries.iter().enumerate() {
            d = d.child(rule()).child(
                row()
                    .flex_wrap()
                    .child(
                        gpui_component::button::Button::new(format!("enabled-{idx}-{j}"))
                            .small()
                            .ghost()
                            .icon(
                                Icon::new(if p.enabled {
                                    Glyph::SquareCheck
                                } else {
                                    Glyph::Square
                                })
                                .size(px(14.)),
                            )
                            .tooltip(if p.enabled {
                                "Disable row"
                            } else {
                                "Enable row"
                            })
                            .accessibility_label(format!(
                                "{name} row {} {}",
                                j + 1,
                                if p.enabled { "enabled" } else { "disabled" }
                            ))
                            .when(p.enabled, |b| b.text_color(rgb(BLUE)))
                            .disabled(self.hub.busy)
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if let Some(p) = s.request_rows(idx).and_then(|r| r.get_mut(j)) {
                                    p.enabled = !p.enabled;
                                    cx.notify();
                                }
                            })),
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
                    .when(
                        p.source["hidden"] == true && p.value.read(cx).value().as_ref() == "••••••",
                        |r| r.child(meta("Protected value")),
                    )
                    .child(
                        gpui_component::button::Button::new(format!("remove-{idx}-{j}"))
                            .small()
                            .ghost()
                            .icon(gpui_component::IconName::Close)
                            .tooltip(format!("Remove row {}", j + 1))
                            .accessibility_label(format!("Remove row {}", j + 1))
                            .disabled(self.hub.busy)
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if let Some(items) = s.request_rows(idx)
                                    && j < items.len()
                                {
                                    items.remove(j);
                                    cx.notify();
                                }
                            })),
                    ),
            );
        }
        d
    }
}

// Use a distinct opaque reference per row. Duplicate keys may refer to different secrets.
fn sensitive(row: &Value) -> bool {
    row["hidden"] == true || pages::studios::collections::protected(field(row, "key"))
}
fn editable_rows(rows: &[Value]) -> Value {
    Value::Array(
        rows.iter()
            .enumerate()
            .map(|(i, r)| {
                let mut row = json!({"key":r["key"],"enabled":r["enabled"]});
                if sensitive(r) {
                    row["masked"] = json!(i + 1)
                } else {
                    row["value"] = r["value"].clone()
                }
                row
            })
            .collect(),
    )
}
fn restore_rows(text: &str, original: &[Value]) -> Result<Vec<Value>, String> {
    let rows: Vec<Value> = serde_json::from_str(text).map_err(|_| "Enter a JSON array of rows.")?;
    let mut seen = std::collections::HashSet::new();
    rows.into_iter()
        .map(|r| {
            let key = required(field(&r, "key"))?;
            let enabled = r
                .get("enabled")
                .map_or(Some(true), Value::as_bool)
                .ok_or("Use true or false for enabled.")?;
            if let Some(token) = r.get("masked") {
                let idx = token
                    .as_u64()
                    .and_then(|i| i.checked_sub(1))
                    .ok_or("Invalid masked row.")? as usize;
                let mut restored = original
                    .get(idx)
                    .filter(|o| {
                        sensitive(o)
                            && o["key"] == key
                            && seen.insert(idx)
                            && r.get("value").is_none()
                    })
                    .ok_or("Keep each masked row with its original key.")?
                    .clone();
                restored["enabled"] = json!(enabled);
                Ok(restored)
            } else {
                let value = r["value"]
                    .as_str()
                    .ok_or("Each row needs a string value.")?;
                Ok(json!({"key":key,"value":value,"enabled":enabled}))
            }
        })
        .collect()
}

#[cfg(test)]
#[test]
fn bulk_edit_keeps_secrets_opaque_and_bound_to_their_keys() {
    let rows = [
        json!({"key":"X-Token","value":"sensitive","enabled":true,"original":1}),
        json!({"key":"Accept","value":"text/plain","enabled":false}),
    ];
    let mut editable = editable_rows(&rows);
    assert!(!editable.to_string().contains("sensitive"));
    editable.as_array_mut().unwrap().reverse();
    assert_eq!(
        restore_rows(&editable.to_string(), &rows).unwrap()[1],
        rows[0]
    );
    editable[1]["key"] = json!("Other");
    assert!(restore_rows(&editable.to_string(), &rows).is_err());
}
