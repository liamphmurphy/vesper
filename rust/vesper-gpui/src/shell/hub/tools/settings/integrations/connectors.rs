use super::*;

impl Workspace {
    pub(super) fn integrations_settings(&self, cx: &Cx) -> Div {
        let connectors = self.hub.rows("Connectors", "connectors");
        let mut d = pref_body().child(self.pref_tabs(
            &[
                &format!("Connectors   {}", connectors.len()),
                "Local plugins",
                "Plugin hosts",
            ],
            cx,
        ));
        if self.pref_tab() == 2 {
            let hosts = self.hub.rows("Plugin hosts", "hosts");
            let mut group = pref_group();
            for (i, h) in hosts.iter().enumerate() {
                let status = if h["online"] == true {
                    pref_status("Online", GREEN)
                } else {
                    pref_status("Offline", MUTED)
                };
                group = group.child(
                    list_row(i, 67.)
                        .child(detail(
                            Glyph::HardDrive,
                            field(h, "host_name"),
                            format!(
                                "{}   ·   {} plugins",
                                field(h, "platform"),
                                array(h, "plugin_states").len()
                            ),
                        ))
                        .child(status),
                );
            }
            if hosts.is_empty() {
                group = group.child(pref_row().child(meta("No desktop plugin hosts connected.")))
            }
            return d.child(group);
        }
        let local = self.pref_tab() == 1;
        d = d.child(
            row()
                .flex_wrap()
                .child(self.pref_filter(cx).flex_1().max_w(px(474.)))
                .child(div().flex_1())
                .child(pref_button(link(
                    "new-connector",
                    "+  New connector…",
                    cx,
                    |s, w, cx| s.resource_form("connectors", Value::Null, w, cx),
                ))),
        );
        let mut shown = 0;
        for (i, v) in connectors.iter().enumerate() {
            let id = field(v, "id");
            let name = field(v, "name");
            if !valid(id)
                || local && v["kind"] != "desktop_stdio"
                || !self.matches_setting(name, cx)
            {
                continue;
            }
            let expanded = self
                .hub
                .tools
                .prefs
                .expanded_connector
                .as_deref()
                .map_or(shown == 0, |k| k == id);
            shown += 1;
            let target = if expanded {
                String::new()
            } else {
                id.to_owned()
            };
            let kind = match field(v, "kind") {
                "desktop_stdio" => "Local process",
                "server_stdio" => "Server process",
                _ => "Remote HTTP",
            };
            let hint = format!("{kind}   ·   {} tools", array(v, "tools").len());
            let err = field(v, "last_error");
            let error_visible = self.hub.tools.prefs.integrations.error.as_deref() == Some(id);
            let needs_login = v["auth_kind"] == "oauth" && v["status"] == "needs_sign_in";
            let state = if needs_login {
                pref_status("Sign-in required", hig::ORANGE)
            } else if !err.is_empty() {
                pref_status("Test failed", hig::ORANGE)
            } else if v["status"] == "connected" {
                pref_status("Connected", GREEN)
            } else if v["status"] == "needs_sign_in" {
                pref_status("Sign-in required", hig::ORANGE)
            } else {
                pref_status("Offline", MUTED)
            };
            let path = format!("connectors/{id}");
            let test = format!("{path}/test");
            let probe = if needs_login {
                sign_in_button(i, v, OAuth::Connector, false, cx)
            } else if !err.is_empty() && !error_visible {
                let id = id.to_owned();
                link(("error", i), "View error", cx, move |s, _, _| {
                    s.hub.tools.prefs.integrations.error = Some(id.clone())
                })
            } else {
                link(("probe", i), "Test connection", cx, move |s, w, cx| {
                    s.hub_write(Method::POST, test.clone(), None, w, cx)
                })
            };
            let delete = remove(name.into(), path.clone(), cx);
            let owner = cx.weak_entity();
            let old = v.clone();
            let restart_path = format!("{path}/restart");
            let stop_path = format!("{path}/stop");
            let logs_path = format!("/api/v1/{path}/logs");
            let logs_title = format!("{name} · logs");
            let more = more(("connector", i), name).dropdown_menu(move |menu, _, _| {
                let (o_edit, o_restart, o_stop, o_logs) =
                    (owner.clone(), owner.clone(), owner.clone(), owner.clone());
                let (old, restart_path, stop_path, logs_path, logs_title) = (
                    old.clone(),
                    restart_path.clone(),
                    stop_path.clone(),
                    logs_path.clone(),
                    logs_title.clone(),
                );
                menu.item(PopupMenuItem::new("Edit…").on_click(move |_, w, cx| {
                    let _ = o_edit.update(cx, |s, cx| {
                        s.resource_form("connectors", old.clone(), w, cx)
                    });
                }))
                .item(PopupMenuItem::new("Restart").on_click(move |_, w, cx| {
                    let _ = o_restart.update(cx, |s, cx| {
                        s.hub_write(Method::POST, restart_path.clone(), None, w, cx)
                    });
                }))
                .item(PopupMenuItem::new("Stop").on_click(move |_, w, cx| {
                    let _ = o_stop.update(cx, |s, cx| {
                        s.hub_write(Method::POST, stop_path.clone(), None, w, cx)
                    });
                }))
                .item(PopupMenuItem::new("View logs…").on_click(move |_, w, cx| {
                    let _ = o_logs.update(cx, |s, cx| {
                        let title = logs_title.clone();
                        s.request(
                            Method::GET,
                            logs_path.clone(),
                            None,
                            w,
                            cx,
                            move |s, res, w, cx| match res {
                                Ok(v) => {
                                    let text = v["logs"]
                                        .as_str()
                                        .map(str::to_owned)
                                        .unwrap_or_else(|| {
                                            serde_json::to_string_pretty(&v)
                                                .unwrap_or_else(|_| "{}".into())
                                        });
                                    s.result_sheet(&title, &text, w, cx);
                                }
                                Err(e) => s.hub.notice = Some(e.into()),
                            },
                        );
                    });
                }))
                .item(delete())
            });
            let mut group = pref_group().child(
                list_row(0, 76.)
                    .child(
                        detail(Glyph::HardDrive, name, hint)
                            .id(("policies", i))
                            .cursor_pointer()
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.hub.tools.prefs.expanded_connector = Some(target.clone());
                                cx.notify()
                            })),
                    )
                    .child(state.w(rems(12.)))
                    .child(pref_button(probe))
                    .child(more),
            );
            if (error_visible || needs_login) && !err.is_empty() {
                group = group.child(pref_row().child(pref_hint(err.to_owned(), hig::ORANGE)))
            }
            if expanded {
                group = group.child(self.connector_access(v, cx))
            }
            d = d.child(group);
        }
        if shown == 0 {
            d = d.child(pref_group().child(pref_row().child(meta(if local {
                "No matching local plugins."
            } else {
                "No matching connectors. Add a connector or clear the filter."
            }))));
        }
        d.child(pref_hint(
            "Ask requires approval before each call. Off prevents that tool from running.",
            MUTED,
        ))
    }

    fn connector_access(&self, v: &Value, cx: &Cx) -> Div {
        let id = string(v, "id");
        let people = self.hub.rows("Personas", "personas");
        let selected = lines(v, "persona_ids");
        let caption = match selected.len() {
            0 => "None".into(),
            1 => people
                .iter()
                .find(|p| p["id"] == selected[0])
                .map(|p| string(p, "name"))
                .unwrap_or_else(|| "Restricted persona".into()),
            n => format!("{n} personas"),
        };
        let options = people
            .iter()
            .map(|p| (string(p, "id"), string(p, "name")))
            .collect::<Vec<_>>();
        let owner = cx.weak_entity();
        let path = format!("connectors/{id}");
        let rev = n(v, "revision");
        let picker = pref_button(button(
            SharedString::from(format!("personas-{id}")),
            caption,
        ))
        .dropdown_caret(true)
        .disabled(options.is_empty() || self.saving_setting("Connectors"))
        .dropdown_menu(move |mut menu, _, _| {
            for (person, name) in &options {
                let (owner, name, path) = (owner.clone(), name.clone(), path.clone());
                let mut ids = selected.clone();
                let on = ids.contains(person);
                if on {
                    ids.retain(|p| p != person)
                } else {
                    ids.push(person.clone())
                }
                menu = menu.item(PopupMenuItem::new(name.clone()).checked(on).on_click(
                    move |_, _, cx| {
                        let _ = owner.update(cx, |s, cx| {
                            s.ask(
                                format!(
                                    "{} connector access for {name}?",
                                    if on { "Remove" } else { "Allow" }
                                ),
                                Method::PATCH,
                                path.clone(),
                                Some(json!({"revision":rev,"persona_ids":ids})),
                                cx,
                            )
                        });
                    },
                ));
            }
            menu.scrollable(true)
        });
        let mut body = stack()
            .px_5()
            .pb_3()
            .child(rule())
            .child(
                row()
                    .flex_wrap()
                    .min_h(px(69.))
                    .child(setting(
                        "Persona access",
                        "Only selected personas can request these tools.",
                    ))
                    .child(picker),
            )
            .child(rule())
            .child(label("Tool permissions").pt_4().pb_2());
        let tools = array(v, "tools");
        for (i, tool) in tools.iter().enumerate() {
            let name = field(tool, "name");
            let description = field(tool, "description");
            let mut segments = row().gap_1().p_1().rounded_md().bg(rgb(hig::SUNKEN));
            for (key, title) in [("allow", "Allow"), ("ask", "Ask"), ("off", "Off")] {
                let (name, path, connector) = (
                    name.to_owned(),
                    format!("connectors/{id}"),
                    string(v, "name"),
                );
                let active = tool["policy"] == key;
                segments = segments.child(
                    tab(
                        (SharedString::from(format!("{id}-{key}")), i),
                        title,
                        active,
                    )
                    .disabled(self.saving_setting("Connectors"))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if active {
                            return;
                        }
                        let action = match key {
                            "allow" => "Allow without asking",
                            "ask" => "Ask before use",
                            _ => "Disable",
                        };
                        s.ask(
                            format!("{action} · {connector} / {name}?"),
                            Method::PATCH,
                            path.clone(),
                            Some(json!({"revision":rev,"policies":{(name.clone()):key}})),
                            cx,
                        );
                    })),
                );
            }
            body = body.child(
                row()
                    .flex_wrap()
                    .min_h(px(48.))
                    .child(
                        div().flex_1().min_w(rems(10.)).child(
                            if description.is_empty() {
                                name
                            } else {
                                description
                            }
                            .to_owned(),
                        ),
                    )
                    .child(segments),
            );
        }
        if tools.is_empty() {
            body = body.child(meta("No tools discovered. Test the connection to refresh."))
        }
        body
    }
}
