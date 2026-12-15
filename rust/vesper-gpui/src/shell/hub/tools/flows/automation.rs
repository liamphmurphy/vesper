use super::*;
impl Workspace {
    fn trigger_form(&mut self, id: String, old: Value, w: &mut Window, cx: &mut Cx) {
        let create = old.is_null();
        let mut fields = vec![item("Name", field(&old, "name"))];
        if create {
            fields.push(item("Event kind", "pr_event"))
        }
        fields.push(area(
            "Filter · JSON",
            if create {
                "{}".into()
            } else {
                old["filter"].to_string()
            },
        ));
        fields.push(item(
            "Cooldown in seconds",
            if create {
                60
            } else {
                n(&old, "cooldown_seconds")
            }
            .to_string(),
        ));
        fields.push(item(
            "Maximum runs per hour",
            if create {
                5
            } else {
                n(&old, "max_runs_per_hour")
            }
            .to_string(),
        ));
        self.form(
            if create {
                "New event trigger"
            } else {
                "Edit trigger"
            },
            "Save",
            fields,
            w,
            cx,
            move |s, v, w, cx| {
                let filter: HashMap<String, String> =
                    serde_json::from_str(&v["Filter · JSON"]).map_err(|e| e.to_string())?;
                let mut body = json!({
                    "name":required(&v["Name"])?,
                    "filter":filter,
                    "cooldown_seconds":number(&v["Cooldown in seconds"],0,86400)?,
                    "max_runs_per_hour":number(&v["Maximum runs per hour"],1,1000)?
                });
                let (method, path) = if create {
                    let kind = &v["Event kind"];
                    let kinds = [
                        "calendar_upcoming",
                        "calendar_ended",
                        "recording_finished",
                        "pr_event",
                        "knowledge_updated",
                        "mail_matched",
                    ];
                    if !kinds.contains(&kind.as_str()) {
                        return Err(format!("Choose one of {}", kinds.join(", ")));
                    }
                    body["workflow_id"] = json!(id);
                    body["kind"] = json!(kind);
                    body["enabled"] = json!(false);
                    (Method::POST, "automations/triggers".into())
                } else {
                    (
                        Method::PATCH,
                        format!("automations/triggers/{}", field(&old, "id")),
                    )
                };
                s.hub_write(method, path, Some(body), w, cx);
                Ok(())
            },
        )
    }
    pub(super) fn automation(&self, section: usize, cx: &Cx) -> Div {
        let mut d = stack().child(heading(
            ["", "Event triggers", "Templates", "Activity log"][section],
        ));
        if section == 1 {
            d = d.child(muted(
                "New triggers start paused. Test them with a sample payload before enabling them.",
            ));
            let mut add = row().flex_wrap();
            for (i, f) in self
                .hub
                .rows("Automation", "workflows")
                .iter()
                .enumerate()
                .filter(|(_, v)| n(v, "published_version") > 0)
            {
                let key = string(f, "id");
                add = add.child(link(
                    ("add-trigger", i),
                    format!("+ {}", field(f, "name")),
                    cx,
                    move |s, w, cx| s.trigger_form(key.clone(), Value::Null, w, cx),
                ))
            }
            d = d.child(add);
            if self
                .hub
                .rows("Automation", "workflows")
                .iter()
                .all(|v| n(v, "published_version") == 0)
            {
                d = d.child(muted("Publish a workflow to add its first trigger."))
            }
            for (i, t) in self.hub.rows("Triggers", "triggers").iter().enumerate() {
                let id = string(t, "id");
                if !valid(&id) {
                    continue;
                }
                let path = format!("automations/triggers/{id}");
                let test = format!("{path}/test");
                let del = path.clone();
                let on = t["enabled"] == true;
                let old = t.clone();
                d = d.child(
                    card()
                        .child(
                            row()
                                .child(label(string(t, "name")).flex_1())
                                .child(status(if on { "enabled" } else { "paused" })),
                        )
                        .child(muted(format!(
                            "{}   ·   {}",
                            field(t, "kind"),
                            field(t, "workflow_name")
                        )))
                        .child(
                            row()
                                .flex_wrap()
                                .child(link(("trigger-edit", i), "Edit", cx, move |s, w, cx| {
                                    s.trigger_form(id.clone(), old.clone(), w, cx)
                                }))
                                .child(link(("dry", i), "Test…", cx, move |s, w, cx| {
                                    let path = test.clone();
                                    s.form(
                                        "Simulate trigger",
                                        "Dry run",
                                        vec![area("Sample payload · JSON", "{}")],
                                        w,
                                        cx,
                                        move |s, f, w, cx| {
                                            let payload: serde_json::Map<String, Value> =
                                                serde_json::from_str(&f["Sample payload · JSON"])
                                                    .map_err(|e| e.to_string())?;
                                            s.hub_write(
                                                Method::POST,
                                                path.clone(),
                                                Some(json!({"payload":payload,"dry_run":true})),
                                                w,
                                                cx,
                                            );
                                            Ok(())
                                        },
                                    )
                                }))
                                .child(link(
                                    ("toggle", i),
                                    if on { "Pause…" } else { "Enable…" },
                                    cx,
                                    move |s, _, cx| {
                                        s.ask(
                                            if on {
                                                "Pause this trigger?"
                                            } else {
                                                "Allow matching events to start runs automatically?"
                                            }
                                            .into(),
                                            Method::PATCH,
                                            path.clone(),
                                            Some(json!({"enabled":!on})),
                                            cx,
                                        )
                                    },
                                ))
                                .child(link(
                                    ("remove-trigger", i),
                                    "Delete…",
                                    cx,
                                    move |s, _, cx| {
                                        s.ask(
                                            "Delete this event trigger?".into(),
                                            Method::DELETE,
                                            del.clone(),
                                            None,
                                            cx,
                                        )
                                    },
                                )),
                        ),
                )
            }
        } else if section == 2 {
            for (i, t) in self.hub.rows("Blueprints", "templates").iter().enumerate() {
                let slug = string(t, "slug");
                if !valid(&slug) {
                    continue;
                }
                d = d.child(
                    card()
                        .child(
                            row()
                                .child(label(string(t, "name")).flex_1())
                                .child(chip(string(t, "category"), BLUE)),
                        )
                        .child(div().child(string(t, "description")))
                        .child(muted(string(t, "trigger_kind")))
                        .child(link(("install", i), "Install…", cx, move |s, _, cx| {
                            s.ask(
                                "Install this workflow and its trigger?".into(),
                                Method::POST,
                                format!("automations/templates/{slug}/install"),
                                Some(json!({})),
                                cx,
                            )
                        })),
                )
            }
        } else {
            if self.hub.rows("Event log", "events").is_empty() {
                d = d.child(muted("No trigger activity yet."))
            }
            for (i, e) in self.hub.rows("Event log", "events").iter().enumerate() {
                let id = string(e, "workflow_run_id");
                d = d.child(
                    card()
                        .child(
                            row()
                                .child(label(string(e, "trigger_name")).flex_1())
                                .child(status(field(e, "status"))),
                        )
                        .child(muted(string(e, "created_at")))
                        .child(div().child(string(e, "detail")))
                        .when(valid(&id), |c| {
                            c.child(link(("activity", i), "Open run", cx, move |s, w, cx| {
                                s.hub_open(&format!("/workflows/runs/{id}"), w, cx)
                            }))
                        }),
                )
            }
        }
        body(("automation", section), d)
    }
}
