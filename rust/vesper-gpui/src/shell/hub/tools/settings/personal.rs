use super::*;

mod appearance;
mod templates;

#[derive(Default)]
pub(super) struct State {
    pub(super) fields: Option<[Entity<InputState>; 3]>,
    pub(super) upload_error: Option<String>,
    pub(super) persona: String,
    pub(super) expanded: bool,
    pub(super) gates: bool,
    palette_focus: Option<FocusHandle>,
    palette_edit_dark: Option<bool>,
    palette_token: Option<String>,
    palette_advanced: bool,
    palette_hex: Option<Entity<InputState>>,
    palette_error: Option<String>,
    template_space: String,
    template_persona: String,
}

impl State {
    pub(super) fn leave(&mut self) {
        self.fields = None;
        self.palette_focus = None;
        self.palette_hex = None;
        self.palette_error = None;
        self.upload_error = None;
    }
}

impl Workspace {
    pub(super) fn focus_palette(&mut self, w: &mut Window, cx: &mut Cx) {
        let handle = cx.focus_handle();
        w.focus(&handle, cx);
        self.hub.tools.prefs.personal.palette_focus = Some(handle);
    }
    pub(in crate::shell) fn leave_settings(&mut self) {
        self.hub.tools.prefs.personal.leave();
    }
    pub(super) fn personal_pane(&self, page: &'static str, cx: &Cx) -> Div {
        match page {
            "you" => self.profile_settings(cx),
            "appearance" => self.personal_appearance(cx),
            "memory" => pref_body()
                .child(self.pref_tabs(
                    &["Recall sources", "Saved memories", "Insights & tools"],
                    cx,
                ))
                .child(match self.pref_tab() {
                    1 if self
                        .hub
                        .tools
                        .prefs
                        .target
                        .as_ref()
                        .is_some_and(|t| t.memory_focus_id.is_some()) =>
                    {
                        self.resource_list("memory", cx)
                    }
                    1 => stack()
                        .gap_3()
                        .child(self.pref_filter(cx))
                        .child(self.resource_list("memory", cx)),
                    2 => self.memory_tools_tab(cx),
                    _ => self.recall_settings(cx),
                }),
            "prompt-templates" => self.templates_pane(cx),
            "personas" => self.personas_pane(cx),
            "sign-in" => self.owner_settings(cx),
            _ => div(),
        }
    }

    fn memory_tools_tab(&self, cx: &Cx) -> Div {
        let insights_data = self.hub.data("Memory insights");
        let insights = array(insights_data, "insights");
        let mut insights_card = pref_group().child(
            pref_row()
                .child(setting(
                    "Sleep pass & memory insights",
                    if insights.is_empty() {
                        "No open duplicates or stale memory insights.".to_owned()
                    } else {
                        format!(
                            "{} open insight{} ready for review.",
                            insights.len(),
                            if insights.len() == 1 { "" } else { "s" }
                        )
                    },
                ))
                .child(
                    pref_button(link("run-sleep-pass", "Run sleep pass", cx, |s, w, cx| {
                        s.hub_write(Method::POST, "memories/insights/run".into(), None, w, cx)
                    }))
                    .disabled(self.hub.busy)
                    .debug_selector(|| "memory-run-sleep-pass".into()),
                ),
        );

        for (i, ins) in insights.iter().enumerate() {
            let id = string(ins, "id");
            if !valid(&id) {
                continue;
            }
            let kind = field(ins, "kind");
            let summary = if !field(ins, "summary").is_empty() {
                field(ins, "summary")
            } else {
                field(ins, "title")
            };
            let resolve = |action: &'static str, label_txt: &'static str| {
                let path = format!("memories/insights/{id}/resolve");
                link(
                    (SharedString::from(format!("insight-{action}")), i),
                    label_txt,
                    cx,
                    move |s, w, cx| {
                        s.hub_write(
                            Method::POST,
                            path.clone(),
                            Some(json!({"action": action})),
                            w,
                            cx,
                        )
                    },
                )
            };
            let mut actions = row().flex_wrap().gap_2();
            if kind == "duplicate" {
                actions = actions
                    .child(pref_button(resolve("retire_older", "Retire older")))
                    .child(pref_button(resolve("keep_both", "Keep both")));
            } else if kind == "stale" {
                actions = actions
                    .child(pref_button(resolve("keep_fresh", "Keep fresh")))
                    .child(pref_button(resolve("forget", "Forget")));
            }
            actions = actions.child(pref_button(resolve("dismiss", "Dismiss")));
            insights_card = insights_card.child(rule()).child(
                pref_row()
                    .child(setting(
                        if kind.is_empty() { "Insight" } else { kind },
                        summary.to_owned(),
                    ))
                    .child(actions),
            );
        }

        let transfer_card = pref_group()
            .child(
                pref_row()
                    .child(setting(
                        "Export memories",
                        "Download all saved memories as JSON and copy to the clipboard.",
                    ))
                    .child(
                        pref_button(link("export-memories", "Export JSON", cx, |s, w, cx| {
                            s.request(
                                Method::GET,
                                "/api/v1/memories/export".into(),
                                None,
                                w,
                                cx,
                                |s, res, w, cx| match res {
                                    Ok(v) => {
                                        let text = serde_json::to_string_pretty(&v)
                                            .unwrap_or_else(|_| "{}".into());
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            text.clone(),
                                        ));
                                        s.result_sheet(
                                            "Exported memories JSON (copied to clipboard)",
                                            &text,
                                            w,
                                            cx,
                                        );
                                    }
                                    Err(e) => s.hub.notice = Some(e.into()),
                                },
                            );
                        }))
                        .debug_selector(|| "memory-export-json".into()),
                    ),
            )
            .child(rule())
            .child(
                pref_row()
                    .child(setting(
                        "Import memories",
                        "Paste an exported memories JSON array or {\"memories\": [...]} object.",
                    ))
                    .child(
                        pref_button(link("import-memories", "Import JSON…", cx, |s, w, cx| {
                            s.form(
                                "Import memories",
                                "Import",
                                vec![area("Memories JSON", "")],
                                w,
                                cx,
                                |s, f, w, cx| {
                                    let parsed: Value = serde_json::from_str(&f["Memories JSON"])
                                        .map_err(|_| "Enter valid JSON.".to_owned())?;
                                    let body = if parsed.is_array() {
                                        json!({"memories": parsed})
                                    } else if parsed["memories"].is_array() {
                                        parsed
                                    } else {
                                        return Err(
                                            "JSON must be an array or an object with a \"memories\" array."
                                                .into(),
                                        );
                                    };
                                    s.hub_write(
                                        Method::POST,
                                        "memories/import".into(),
                                        Some(body),
                                        w,
                                        cx,
                                    );
                                    Ok(())
                                },
                            )
                        }))
                        .debug_selector(|| "memory-import-json".into()),
                    ),
            )
            .child(rule())
            .child(
                pref_row()
                    .child(setting(
                        "Forget everything",
                        "Permanently delete all saved memories in this workspace.",
                    ))
                    .child(
                        link("forget-all-memories", "Forget everything…", cx, |s, _, cx| {
                            s.ask(
                                "Permanently delete all saved memories? This cannot be undone."
                                    .into(),
                                Method::DELETE,
                                "memories".into(),
                                None,
                                cx,
                            )
                        })
                        .text_color(rgb(RED))
                        .debug_selector(|| "memory-forget-all".into()),
                    ),
            );

        stack()
            .gap_5()
            .child(
                stack()
                    .gap_3()
                    .child(pref_header("Insights"))
                    .child(insights_card),
            )
            .child(
                stack()
                    .gap_3()
                    .child(pref_header("Import, export & reset"))
                    .child(transfer_card),
            )
    }
}

#[cfg(all(test, feature = "snapshots"))]
mod tests {
    use super::*;

    fn click(ui: &mut VisualTestContext, name: &'static str) {
        let bounds = ui
            .debug_bounds(name)
            .unwrap_or_else(|| panic!("Missing {name}"));
        ui.simulate_click(bounds.center(), Default::default());
        ui.run_until_parked();
    }

    #[gpui::test]
    fn memory_insights_and_import_export_run_inline(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(Method, String)>::new()));
        let recorded = calls.clone();
        let mut view = None;
        let handle = cx.open_window(size(px(1100.), px(900.)), |w, cx| {
            let ws = cx.new(|cx| {
                let mut s = Workspace::new(w, cx);
                s.client = Some(crate::live::settings_fixture(cx, move |method, path, _| {
                    recorded.borrow_mut().push((method, path.to_owned()));
                    match path {
                        "/api/v1/memories?limit=100" => json!({"memories":[]}),
                        "/api/v1/search/source-settings" => json!({"sources":[]}),
                        "/api/v1/memories/insights?status=open" => json!({"insights":[]}),
                        "/api/v1/memories/insights/run" => json!({"ok":true}),
                        "/api/v1/memories/export" => json!({"memories":[{"title":"Fact"}]}),
                        _ => json!({}),
                    }
                }));
                s
            });
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let ws = view.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);

        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.settings_page("memory", w, cx);
                s.set_pref_tab(2, cx);
            })
        });
        ui.run_until_parked();

        click(&mut ui, "memory-run-sleep-pass");
        click(&mut ui, "memory-export-json");

        let seen = calls.borrow();
        assert!(
            seen.iter()
                .any(|(m, p)| *m == Method::POST && p == "/api/v1/memories/insights/run")
        );
        assert!(
            seen.iter()
                .any(|(m, p)| *m == Method::GET && p == "/api/v1/memories/export")
        );
    }
}
