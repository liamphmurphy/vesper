use super::*;

// The API replaces all fields. Never drop an exclusion when a flag changes.
fn recall_body(v: &Value) -> Value {
    json!({"source_kind":v["source_kind"],"enabled":v["enabled"],"local_only":v["local_only"],"excluded_folders":lines(v,"excluded_folders")})
}
impl Workspace {
    pub(super) fn recall_settings(&self, cx: &Cx) -> Div {
        let sources = self.hub.rows("Recall sources", "sources");
        let busy = self.saving_setting("Recall sources");
        let wide = self.roomy(cx);
        let d = stack()
            .gap_3()
            .child(pref_header("Sources"))
            .when(wide, |d| {
                d.child(
                    row()
                        .px_5()
                        .gap_3()
                        .child(meta("Source").flex_1())
                        .child(meta("Where it can be used").w(rems(16.)))
                        .child(meta("Indexed").w(rems(10.)))
                        .child(meta("Recall").w(px(76.))),
                )
            });
        let mut list = pref_group();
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
            let excluded = lines(v, "excluded_folders");
            let name = match kind {
                "mail" => "mailbox",
                _ => "folder",
            };
            let hint = if !excluded.is_empty() {
                format!("Excluded {name} · {}", excluded.join(", "))
            } else {
                match kind {
                    "page" => "All folders",
                    "chat" => "All conversations",
                    "mail" => "All mailboxes",
                    _ => "",
                }
                .into()
            };
            let symbol = match kind {
                "page" => Glyph::BookOpen,
                "chat" => Glyph::MessagesSquare,
                "mail" => Glyph::Mail,
                "calendar" => Glyph::Calendar,
                _ => Glyph::Database,
            };
            let mut options = pref_row().min_h(px(72.)).child(
                row()
                    .flex_1()
                    .when(!wide, |r| r.flex_none().w_full())
                    .child(hig::icon(symbol, BLUE, 16.))
                    .child(setting(title, hint)),
            );
            let known = v["enabled"].is_boolean() && v["local_only"].is_boolean();
            let body = recall_body(v);
            let id = format!("recall-source-{i}");
            let label = title.to_owned();
            let per_source = row().when(wide, |r| r.w(rems(16.)));
            options = options.child(if known {
                per_source.child(models::picker(
                    id,
                    format!("{title} · Where it can be used"),
                    if local { "local" } else { "cloud" },
                    vec![
                        ("local".into(), "Local only".into()),
                        ("cloud".into(), "Cloud + local".into()),
                    ],
                    busy || !enabled,
                    cx,
                    move |s, key, _, cx| {
                        let mut next = body.clone();
                        next["local_only"] = json!(key == "local");
                        let prompt = if key == "local" {
                            "Restrict recall to local models for"
                        } else {
                            "Allow cloud models to receive recalled content from"
                        };
                        s.ask(
                            format!("{prompt} {label}?"),
                            Method::PUT,
                            "search/source-settings".into(),
                            Some(next),
                            cx,
                        )
                    },
                ))
            } else {
                per_source.child(pref_status("Unknown", GOLD))
            });
            let unit = match kind {
                "page" => "page",
                "mail" => "message",
                "chat" => "chat",
                "calendar" => "event",
                _ => "document",
            };
            let count = v["docs"]
                .as_u64()
                .map(|n| format!("{n} {unit}{}", if n == 1 { "" } else { "s" }))
                .unwrap_or_else(|| "—".into());
            options = options.child(meta(count).when(wide, |d| d.w(rems(10.))));
            let mut body = recall_body(v);
            body["enabled"] = json!(!enabled);
            let question = format!(
                "{} automatic recall from {title}?",
                if enabled { "Disable" } else { "Enable" }
            );
            let mut controls = row().gap_1().when(wide, |r| r.w(px(76.))).child(
                pref_switch(("recall", i), title, enabled)
                    .disabled(busy || !known)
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
            if matches!(kind, "page" | "mail") || !excluded.is_empty() {
                let name = if kind == "mail" {
                    "Excluded mailboxes"
                } else {
                    "Excluded folders"
                };
                let body = recall_body(v);
                controls = controls.child(
                    link(("exclude", i), "…", cx, move |s, w, cx| {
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
                    })
                    .tooltip(name)
                    .accessibility_label(name)
                    .disabled(busy || !known || !enabled),
                );
            }
            list = list
                .when(i > 0, |d| d.child(rule()))
                .child(options.child(controls));
        }
        d.child(list)
            .child(
                pref_hint(
                    "Local only restricts recall to models running on this device.",
                    BLUE,
                )
                .mt_3(),
            )
            .child(pref_hint(
                "Cloud + local lets cloud models use recalled content when answering.",
                MUTED,
            ))
            .when(
                sources.iter().any(|v| v["source_kind"] == "calendar"),
                |d| {
                    d.child(row().justify_end().child(link(
                        "calendar-access",
                        "Review Calendar access ↗",
                        cx,
                        |s, w, cx| s.settings_page("calendar", w, cx),
                    )))
                },
            )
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
