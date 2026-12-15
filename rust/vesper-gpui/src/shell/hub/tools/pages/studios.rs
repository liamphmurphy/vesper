use super::*;
fn json_field(name: &'static str, v: &Value, key: &str) -> Field {
    area(
        name,
        if v[key].is_array() {
            serde_json::to_string_pretty(&v[key]).unwrap()
        } else {
            "[]".into()
        },
    )
}
fn response(v: &Value) -> Div {
    let raw = field(v, "response_body");
    let code = n(v, "status_code");
    let body = if raw.len() < 64 * 1024
        && let Ok(v) = read_json(raw)
    {
        let formatted = serde_json::to_string_pretty(&v).unwrap_or_default();
        div()
            .min_w_0()
            .text_sm()
            .child(crate::shell::style::json_text(formatted))
    } else {
        lines_view(raw.chars().take(65536).collect::<String>())
    };
    card()
        .child(
            row()
                .child(chip(
                    format!("{code} {}", field(v, "status_text")),
                    if (200..400).contains(&code) {
                        GREEN
                    } else {
                        RED
                    },
                ))
                .child(muted(format!(
                    "{} ms    ·    {} B",
                    n(v, "duration_ms"),
                    n(v, "size_bytes")
                ))),
        )
        .child(muted(string(v, "resolved_url")).truncate())
        .child(lines_view(string(v, "error")).text_color(rgb(RED)))
        .child(body.font_family("Menlo"))
        .when(v["response_truncated"] == true || raw.len() >= 65536, |c| {
            c.child(muted("Response preview truncated."))
        })
}
impl Workspace {
    pub(in crate::shell::hub::tools) fn collection_form(&mut self, w: &mut Window, cx: &mut Cx) {
        s_form(
            self,
            w,
            cx,
            "New workspace",
            "http/workspaces",
            "Name",
            "name",
        )
    }
    pub(in crate::shell::hub::tools) fn request_form(
        &mut self,
        v: Value,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let id = field(&v, "id");
        let (method, path) = if id.is_empty() {
            (
                Method::POST,
                format!("http/workspaces/{}/requests", self.selected(Http)),
            )
        } else {
            (Method::PUT, format!("http/requests/{id}"))
        };
        let fields = vec![
            item("Name", field(&v, "name")),
            item("Method", initial(&v, "method", "GET")),
            item("URL", field(&v, "url")),
            json_field("Parameters", &v, "params"),
            json_field("Headers", &v, "headers"),
            item("Body mode", initial(&v, "body_mode", "none")),
            area("Body", field(&v, "body")),
            item("Timeout · ms", n(&v, "timeout_ms").max(1000).to_string()),
        ];
        self.form("Saved request", "Save", fields, w, cx, move |s, f, w, cx| {
            let mut data = json!({"name":required(&f["Name"])?,"method":required(&f["Method"])?.to_uppercase(),"url":required(&f["URL"])?,
 "params":read_json(&f["Parameters"])?,"headers":read_json(&f["Headers"])?,"body":f["Body"],"body_mode":f["Body mode"],"timeout_ms":number(&f["Timeout · ms"],1,120000)?});
            for key in ["folder_id", "auth", "sort_order", "body_form", "follow_redirects"] {
                if !v[key].is_null() {
                    data[key] = v[key].clone()
                }
            }
            s.hub_write(method.clone(), path.clone(), Some(data), w, cx);
            Ok(())
        })
    }
    pub(super) fn http_page(&self, cx: &Cx) -> Div {
        let id = self.selected(Http);
        let mut d = stack().gap_3();
        if id.is_empty() {
            return d
                .child(
                    row()
                        .child(heading("HTTP Client"))
                        .child(link("new", "+ Workspace", cx, Self::collection_form).primary()),
                )
                .child(self.index_cards(Http, cx));
        }
        let b = self.hub.data("Collection");
        let space = &b["workspace"];
        if space["id"] != id {
            return d.child(muted("Loading workspace…"));
        }
        let root = format!("http/workspaces/{id}");
        let import = format!("{root}/import");
        d = d
            .child(
                row()
                    .flex_wrap()
                    .child(heading(title(space)))
                    .child(link("import", "Import…", cx, move |s, w, cx| {
                        let path = import.clone();
                        s.form("Import collection", "Import", vec![item("Format · curl, openapi or bru", "curl"), area("Content", "")], w, cx, move |s, f, w, cx| {
                            let data = json!({"format":f["Format · curl, openapi or bru"],"content":required(&f["Content"])?});
                            s.hub_write(Method::POST, path.clone(), Some(data), w, cx);
                            Ok(())
                        })
                    }))
                    .child(link("new", "+ Request", cx, |s, w, cx| s.request_form(Value::Null, w, cx)).primary()),
            )
            .child(self.page_tabs(Http, &["Requests", "Environments", "History"], cx));
        if self.section(Http) == 2 {
            for v in self.hub.rows("History", "executions") {
                d = d.child(response(v))
            }
            return d;
        }
        if self.section(Http) == 1 {
            let path = format!("{root}/environments");
            d = d.child(link("env", "+ Environment", cx, move |s, w, cx| {
                let path = path.clone();
                s.form("Environment", "Save", vec![item("Name", ""), area("Variables · JSON", "[]")], w, cx, move |s, f, w, cx| {
                    let data = json!({"name":required(&f["Name"])?,"variables":read_json(&f["Variables · JSON"])?});
                    s.hub_write(Method::POST, path.clone(), Some(data), w, cx);
                    Ok(())
                })
            }));
            for (i, env) in array(b, "environments").iter().enumerate() {
                let eid = string(env, "id");
                let route = format!("{root}/active-environment");
                let active = space["active_environment_id"] == eid;
                d = d.child(
                    card().child(
                        row()
                            .child(label(title(env)).flex_1())
                            .child(clear(
                                ("del", i),
                                format!("http/environments/{eid}"),
                                env,
                                cx,
                            ))
                            .child(
                                link(
                                    ("env", i),
                                    if active { "Active" } else { "Activate" },
                                    cx,
                                    move |s, w, cx| {
                                        s.hub_write(
                                            Method::PATCH,
                                            route.clone(),
                                            Some(json!({"environment_id":eid})),
                                            w,
                                            cx,
                                        )
                                    },
                                )
                                .disabled(active),
                            ),
                    ),
                )
            }
            return d.child(clear("delete", root, space, cx));
        }
        let folder = format!("{root}/folders");
        d = d.child(
            row()
                .flex_wrap()
                .child(link("new-folder", "+ Folder", cx, move |s, w, cx| {
                    s_form(s, w, cx, "New folder", &folder, "Name", "name")
                }))
                .children(array(b, "folders").iter().map(|v| muted(title(v)))),
        );
        if self.feedback(Http).is_object() {
            d = d.child(response(self.feedback(Http)))
        }
        for (i, r) in array(b, "requests").iter().enumerate() {
            let id = string(r, "id");
            if !valid(&id) {
                continue;
            }
            let path = format!("http/requests/{id}");
            let old = r.clone();
            d = d.child(
                card()
                    .child(
                        row()
                            .child(chip(string(r, "method"), GREEN))
                            .child(label(title(r)).flex_1())
                            .child(link(("edit", i), "Edit", cx, move |s, w, cx| {
                                s.request_form(old.clone(), w, cx)
                            }))
                            .child(
                                change(
                                    ("send", i),
                                    "Send…",
                                    cx,
                                    format!(
                                        "Send {} {} using the active environment?",
                                        field(r, "method"),
                                        field(r, "url")
                                    ),
                                    Method::POST,
                                    format!("{path}/run"),
                                    None,
                                )
                                .primary(),
                            )
                            .child(clear(("delete", i), path, r, cx)),
                    )
                    .child(muted(string(r, "url")).truncate()),
            )
        }
        d
    }
    pub(super) fn desktops_page(&self, cx: &Cx) -> Div {
        let id = self.selected(Desktops);
        let cap = &self.hub.data("Desktops")["capabilities"];
        let mut d = stack().gap_3();
        if id.is_empty() {
            return d
                .child(
                    row()
                        .child(heading("Desktops"))
                        .when(crate::shell::host::managed(), |r| {
                            r.child(link(
                                "virtual-machines",
                                "Virtual Machines…",
                                cx,
                                |_, _, cx| crate::shell::host::send("virtual-machines", cx),
                            ))
                        })
                        .child(
                            link("new", "+ Desktop", cx, |s, w, cx| {
                                let f = vec![
                                    item("Name", ""),
                                    item("Mode · desktop or terminal", "desktop"),
                                    item("CPUs", "2"),
                                    item("Memory · MB", "4096"),
                                    item("Nix packages · comma separated", ""),
                                ];
                                s.form("New Linux desktop", "Create", f, w, cx, |s, f, w, cx| {
                                    let data = json!({
                                    "name":required(&f["Name"])?,"os":"linux",
                                    "default_mode":f["Mode · desktop or terminal"],
                                    "cpus":number(&f["CPUs"],1,64)?,
                                    "memory_mb":number(&f["Memory · MB"],512,131072)?,
                                    "width":1440,"height":900,"scale_x100":100,
                                    "nix_packages":parts(&f["Nix packages · comma separated"]),
                                    "mirror_host_auth":false,"auto_start":false
                                    });
                                    s.hub_write(Method::POST, "desktops".into(), Some(data), w, cx);
                                    Ok(())
                                })
                            })
                            .disabled(cap["available"] != true),
                        ),
                )
                .child(muted(
                    "Work with persistent Linux desktops and checkpoints.",
                ))
                .child(
                    card().child(
                        row()
                            .child(status(if cap["available"] == true {
                                "Runner online"
                            } else {
                                "Runner offline"
                            }))
                            .child(muted(string(cap, "note"))),
                    ),
                )
                .child(self.page_tabs(Desktops, &["All", "Running", "Linux", "macOS"], cx))
                .child(self.index_cards(Desktops, cx));
        }
        let v = self.hub.data("Desktop");
        if v["id"] != id {
            return d.child(muted("Loading desktop…"));
        }
        let path = format!("desktops/{id}");
        let mut actions = row().flex_wrap();
        for (verb, name) in [("start", "Start"), ("stop", "Stop")] {
            actions = actions.child(change(
                verb,
                name,
                cx,
                format!("{name} {}?", title(v)),
                Method::POST,
                format!("{path}/{verb}"),
                None,
            ))
        }
        if valid(field(v, "chat_id")) {
            actions = actions.child(chat(string(v, "chat_id"), cx))
        }
        let snap = format!("{path}/snapshots");
        actions = actions.child(link("snapshot", "New snapshot…", cx, move |s, w, cx| {
            s_form(s, w, cx, "New snapshot", &snap, "Name", "name")
        }));
        let mut mode = row().flex_wrap().child(label("Control"));
        for (key, name, text) in [
            ("you", "You", "Keep this desktop private?"),
            ("watch", "Watch", "Allow the agent to see this desktop?"),
            (
                "co_pilot",
                "Co-pilot",
                "Allow the agent to see and control this desktop?",
            ),
        ] {
            mode = mode.child(
                change(
                    key,
                    name,
                    cx,
                    text.into(),
                    Method::PATCH,
                    format!("{path}/control"),
                    Some(json!({"control_mode":key})),
                )
                .disabled(v["control_mode"] == key),
            )
        }
        d = d
            .child(
                row()
                    .child(heading(title(v)))
                    .child(status(field(v, "state"))),
            )
            .child(muted(format!(
                "{} · {} CPUs · {} MB · {} × {}",
                field(v, "os"),
                n(v, "cpus"),
                n(v, "memory_mb"),
                n(v, "width"),
                n(v, "height")
            )))
            .child(muted(string(v, "error")))
            .child(actions)
            .child(mode)
            .child(self.console_panel(cx))
            .child(self.preview_card(
                "View current screen".into(),
                format!("/api/v1/{path}/screenshot"),
                false,
                cx,
            ));
        for (i, snapshot) in array(v, "snapshots").iter().enumerate() {
            let sid = field(snapshot, "id");
            if valid(sid) {
                d = d.child(row().child(label(title(snapshot))).child(change(
                    ("restore", i),
                    "Restore…",
                    cx,
                    format!("Replace the current state with {}?", title(snapshot)),
                    Method::POST,
                    format!("{path}/snapshots/{sid}/restore"),
                    None,
                )))
            }
        }
        d.child(clear("delete", path, v, cx))
    }
}
fn s_form(
    s: &mut Workspace,
    w: &mut Window,
    cx: &mut Cx,
    title: &'static str,
    path: &str,
    label: &'static str,
    key: &'static str,
) {
    let path = path.to_owned();
    s.form(
        title,
        "Create",
        vec![item(label, "")],
        w,
        cx,
        move |s, f, w, cx| {
            let data = json!({(key):required(&f[label])?});
            s.hub_write(Method::POST, path.clone(), Some(data), w, cx);
            Ok(())
        },
    )
}
