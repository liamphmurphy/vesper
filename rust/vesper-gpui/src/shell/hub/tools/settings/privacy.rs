use super::*;

// The API replaces all fields. Never drop an exclusion when a flag changes.
fn recall_body(v: &Value) -> Value {
    json!({"source_kind":v["source_kind"],"enabled":v["enabled"],"excluded_folders":lines(v,"excluded_folders")})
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
            let known = v["enabled"].is_boolean();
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
        d.child(list).when(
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
}

#[cfg(test)]
#[test]
fn recall_edits_keep_exclusions_and_omit_index_metadata() {
    let mut body = recall_body(
        &json!({"source_kind":"mail","docs":22,"enabled":true,"excluded_folders":["Receipts, 2026","Archive"]}),
    );
    body["enabled"] = json!(false);
    assert_eq!(
        body,
        json!({"source_kind":"mail","enabled":false,"excluded_folders":["Receipts, 2026","Archive"]})
    );
}
