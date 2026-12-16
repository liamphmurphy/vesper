use super::*;

// The API replaces all fields. Never drop an exclusion when a flag changes.
fn recall_body(v: &Value) -> Value {
    json!({"source_kind":v["source_kind"],"enabled":v["enabled"],"local_only":v["local_only"],"excluded_folders":lines(v,"excluded_folders")})
}
impl Workspace {
    pub(super) fn recall_settings(&self, cx: &Cx) -> Div {
        let sources = self.hub.rows("Recall sources", "sources");
        let busy = self.saving_setting("Recall sources");
        let mut d = card().child(setting(
            "Automatic recall",
            "Choose which sources Vesper can recall and where their content may be used.",
        ));
        if sources.is_empty() {
            return d.child(muted(if self.hub.pending.contains_key("Recall sources") {
                "Loading sources…"
            } else {
                "No recall sources available."
            }));
        }
        for (i, v) in sources.iter().enumerate() {
            let enabled = v["enabled"] == true;
            let local = v["local_only"] == true;
            let kind = field(v, "source_kind");
            let title = v["label"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(kind);
            let mut options = row()
                .flex_wrap()
                .child(label(title.to_owned()).flex_1())
                .child(muted(format!("{} indexed", n(v, "docs"))));
            for (key, caption, active, prompt) in [
                (
                    "local_only",
                    if local { "Local only" } else { "Cloud + local" },
                    local,
                    if local {
                        "Allow cloud models to receive recalled content from"
                    } else {
                        "Restrict recall to local models for"
                    },
                ),
                (
                    "enabled",
                    if enabled { "✓  On" } else { "Off" },
                    enabled,
                    if enabled {
                        "Disable automatic recall from"
                    } else {
                        "Enable automatic recall from"
                    },
                ),
            ] {
                let mut body = recall_body(v);
                body[key] = json!(!active);
                let question = format!("{prompt} {title}?");
                options = options.child(
                    tab((key, i), caption, active)
                        .disabled(busy || (!enabled && key == "local_only"))
                        .accessibility_label(format!("{title} · {caption}"))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.ask(
                                question.clone(),
                                Method::PUT,
                                "search/source-settings".into(),
                                Some(body.clone()),
                                cx,
                            )
                        })),
                );
            }
            let mut item = stack()
                .gap_1()
                .border_t_1()
                .border_color(rgb(BORDER))
                .pt_2()
                .child(options);
            let excluded = lines(v, "excluded_folders");
            if matches!(kind, "page" | "mail") || !excluded.is_empty() {
                let name = if kind == "mail" {
                    "Excluded mailboxes"
                } else {
                    "Excluded folders"
                };
                let body = recall_body(v);
                item = item.child(
                    row()
                        .child(
                            muted(if excluded.is_empty() {
                                format!("No {}", name.to_lowercase())
                            } else {
                                excluded.join("  ·  ")
                            })
                            .flex_1()
                            .truncate(),
                        )
                        .child(
                            link(
                                ("exclude", i),
                                format!("Edit {}", name.to_lowercase()),
                                cx,
                                move |s, w, cx| {
                                    let body = body.clone();
                                    s.form(
                                        name,
                                        "Save",
                                        vec![area("One per line", excluded.join("\n"))],
                                        w,
                                        cx,
                                        move |s, values, w, cx| {
                                            let mut next = body.clone();
                                            next["excluded_folders"] = json!(
                                                values["One per line"]
                                                    .lines()
                                                    .map(str::trim)
                                                    .filter(|s| !s.is_empty())
                                                    .collect::<Vec<_>>()
                                            );
                                            s.hub_write(
                                                Method::PUT,
                                                "search/source-settings".into(),
                                                Some(next),
                                                w,
                                                cx,
                                            );
                                            Ok(())
                                        },
                                    )
                                },
                            )
                            .disabled(busy || !enabled),
                        ),
                );
            }
            d = d.child(item);
        }
        d
    }

    pub(super) fn privacy_locks(&self, cx: &Cx) -> Div {
        let mut block = card().child(setting(
            "Local-only privacy locks",
            "A locked space or persona can only use local models. Other locks stay in effect when you remove one.",
        ));
        let locks = self.hub.data("Locks");
        if !locks["spaces"].is_array() || !locks["personas"].is_array() {
            return block.child(muted(if self.hub.pending.contains_key("Locks") {
                "Checking locks…"
            } else {
                "Privacy locks unavailable. Refresh to retry."
            }));
        }
        for (key, kind, label) in [
            ("Lock spaces", "spaces", "Spaces"),
            ("Personas", "personas", "Personas"),
        ] {
            let entries = self.hub.rows(key, kind);
            let locked = array(locks, kind);
            let mut choices = row().flex_wrap();
            let mut count = 0;
            for v in entries.iter().chain(
                locked
                    .iter()
                    .filter(|l| !entries.iter().any(|e| e["id"] == l["id"])),
            ) {
                let id = field(v, "id");
                if !valid(id) {
                    continue;
                }
                count += 1;
                let name = field(v, "name");
                let on = locked.iter().any(|l| l["id"] == id);
                let path = format!("{kind}/{id}/local-only");
                let question = if on {
                    format!(
                        "Remove the local-only restriction from {name}? Cloud models may become available."
                    )
                } else {
                    format!("Restrict {name} to local models? Chats will need a local provider.")
                };
                choices = choices.child(
                    tab(
                        SharedString::from(format!("lock-{kind}-{id}")),
                        if on {
                            format!("✓  {name} · Local only")
                        } else {
                            name.into()
                        },
                        on,
                    )
                    .disabled(self.saving_setting("Locks") || self.hub.pending.contains_key(key))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.ask(
                            question.clone(),
                            Method::PUT,
                            path.clone(),
                            Some(json!({"local_only":!on})),
                            cx,
                        )
                    })),
                );
            }
            block = block
                .child(muted(format!("{label}  ·  {} locked", locked.len())))
                .child(choices);
            if self.hub.data(key).is_null() {
                block = block.child(muted(format!(
                    "Full {} list unavailable.",
                    label.to_lowercase()
                )))
            } else if count == 0 {
                block = block.child(muted(format!("No {} yet.", label.to_lowercase())))
            }
        }
        block
    }
}

#[cfg(test)]
#[test]
fn recall_edits_keep_exclusions_and_privacy_but_omit_index_metadata() {
    let mut body = recall_body(
        &json!({"source_kind":"mail","docs":22,"enabled":true,"local_only":true,"excluded_folders":["Receipts, 2026","Archive"]}),
    );
    body["enabled"] = json!(false);
    assert_eq!(
        body,
        json!({"source_kind":"mail","enabled":false,"local_only":true,"excluded_folders":["Receipts, 2026","Archive"]})
    );
}
