use super::*;
use crate::shell::style as hig;
use vesper_client_workbenches::engineering::tools::http_client::{
    DEFAULT_TIMEOUT_MS, MAX_TIMEOUT_MS, MIN_TIMEOUT_MS,
};
fn request_auth(old: &Value, f: &Values) -> Result<Value, String> {
    let kind = &f["Authentication"];
    let same = old["type"] == *kind;
    let mut auth = if same {
        old.clone()
    } else {
        json!({"type":kind})
    };
    let secret = &f["Credential · blank keeps existing"];
    let key = match kind.as_str() {
        "inherit" | "none" => return Ok(auth),
        "bearer" => "token",
        "basic" => {
            auth["username"] = json!(f["Basic username"]);
            "password"
        }
        "apikey" => {
            auth["api_key_name"] = json!(f["API key name"]);
            auth["api_key_in"] = json!(f["API key location"]);
            "api_key_value"
        }
        "oauth2" => {
            let cfg = &mut auth["oauth2"];
            for (k, label) in [
                ("token_url", "Token URL"),
                ("client_id", "Client ID"),
                ("scope", "OAuth scope"),
                ("audience", "OAuth audience"),
            ] {
                cfg[k] = json!(f[label]);
            }
            if !secret.is_empty() {
                cfg["client_secret"] = json!(secret)
            }
            return Ok(auth);
        }
        _ => return Err("Select an authentication method.".into()),
    };
    if !secret.is_empty() {
        auth[key] = json!(secret)
    }
    Ok(auth)
}

mod collections;
use collections::*;
fn response(v: &Value, raw_mode: bool, idx: usize, cx: &Cx) -> Div {
    let copy = |id: &str, title: &str, value: String| {
        link(
            format!("response-{idx}-{id}"),
            title,
            cx,
            move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(value.clone())),
        )
    };

    let raw = field(v, "response_body");
    let code = n(v, "status_code");
    let body = if !raw_mode
        && raw.len() < 64 * 1024
        && let Ok(v) = read_json(raw)
    {
        let formatted = serde_json::to_string_pretty(&v).unwrap_or_default();
        div().min_w_0().text_sm().child(hig::json_text(formatted))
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
        .child(muted(safe_url(field(v, "resolved_url"))).truncate())
        .child(label("Sent request"))
        .child(lines_view(sent_request(v)))
        .child(label("Response headers"))
        .children(
            headers(&v["response_headers"])
                .lines()
                .enumerate()
                .map(|(n, h)| {
                    let value = h.split_once(" · ").map_or(h, |p| p.1);
                    row()
                        .flex_wrap()
                        .child(lines_view(h.to_owned()).flex_1())
                        .child(copy(&format!("value-{n}"), "Copy value", value.into()))
                        .child(copy(&format!("line-{n}"), "Copy line", h.into()))
                }),
        )
        .child(
            row()
                .flex_wrap()
                .child(link(
                    ("format-response", idx),
                    if raw_mode { "Pretty" } else { "Raw" },
                    cx,
                    |s, _, cx| {
                        let p = &mut s.hub.tools.pages;
                        p.raw_http = !p.raw_http;
                        cx.notify()
                    },
                ))
                .child(copy("body", "Copy body", raw.into())),
        )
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
            pairs_field("Parameters", &v, "params"),
            pairs_field("Headers", &v, "headers"),
            pairs_field("Form data", &v, "body_form"),
            item(
                "Follow redirects",
                if v["follow_redirects"] == false {
                    "No"
                } else {
                    "Yes"
                },
            ),
            item("Authentication", initial(&v["auth"], "type", "inherit")),
            item("Basic username", field(&v["auth"], "username")),
            item("API key name", field(&v["auth"], "api_key_name")),
            item(
                "API key location",
                initial(&v["auth"], "api_key_in", "header"),
            ),
            item("Token URL", field(&v["auth"]["oauth2"], "token_url")),
            item("Client ID", field(&v["auth"]["oauth2"], "client_id")),
            item("OAuth scope", field(&v["auth"]["oauth2"], "scope")),
            item("OAuth audience", field(&v["auth"]["oauth2"], "audience")),
            Field("Credential · blank keeps existing", String::new(), 0),
            item("Body mode", initial(&v, "body_mode", "none")),
            area("Body", field(&v, "body")),
            item(
                "Timeout · ms",
                v["timeout_ms"]
                    .as_i64()
                    .filter(|v| *v > 0)
                    .unwrap_or(DEFAULT_TIMEOUT_MS)
                    .to_string(),
            ),
        ];
        let title = if id.is_empty() {
            "New request"
        } else {
            "Saved request"
        };
        self.form(title, "Save", fields, w, cx, move |s, f, w, cx| {
            let timeout = number(&f["Timeout · ms"], MIN_TIMEOUT_MS, MAX_TIMEOUT_MS)?;
            let mut data = json!({
                "name": required(&f["Name"])?,
                "method": required(&f["Method"])?.to_uppercase(),
                "url": required(&f["URL"])?,
                "params": pairs(&f["Parameters"], &v, "params")?,
                "headers": pairs(&f["Headers"], &v, "headers")?,
                "body": f["Body"],
                "body_mode": f["Body mode"],
                "timeout_ms": timeout,
                "auth": request_auth(&v["auth"], f)?,
                "body_form": pairs(&f["Form data"], &v, "body_form")?,
                "follow_redirects": f["Follow redirects"] == "Yes"
            });
            for key in ["folder_id", "sort_order"] {
                if !v[key].is_null() {
                    data[key] = v[key].clone()
                }
            }
            if f.contains_key("Send draft") && method == Method::PUT {
                s.hub_write(
                    Method::POST,
                    format!("{path}/run"),
                    Some(json!({"override":data})),
                    w,
                    cx,
                );
            } else {
                s.hub_write(method.clone(), path.clone(), Some(data), w, cx);
            }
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
                        .child(self.page_heading(Http, cx))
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
                    .child(link("http-settings","Defaults…",cx,|s,w,cx|s.collection_settings("workspaces",s.hub.data("Collection")["workspace"].clone(),w,cx)))
                    .child(link("http-import","Import file…",cx,Self::import_files))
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
            for (idx, v) in self.hub.rows("History", "executions").iter().enumerate() {
                d = d.child(response(v, self.hub.tools.pages.raw_http, idx, cx))
            }
            return d;
        }
        if self.section(Http) == 1 {
            d = d.child(link("env", "+ Environment", cx, |s, w, cx| {
                s.collection_settings("environments", json!({}), w, cx)
            }));
            for (i, env) in array(b, "environments").iter().enumerate() {
                let env_data = env.clone();
                let eid = string(env, "id");
                let route = format!("{root}/active-environment");
                let active = space["active_environment_id"] == eid;
                d = d.child(
                    card().child(
                        row()
                            .child(label(title(env)).flex_1())
                            .child(link(("edit-env", i), "Edit…", cx, move |s, w, cx| {
                                s.collection_settings("environments", env_data.clone(), w, cx)
                            }))
                            .child(clear(
                                ("del", i),
                                format!("http/environments/{eid}"),
                                env,
                                cx,
                            ))
                            .child(link(
                                ("env", i),
                                if active {
                                    "Active · Clear"
                                } else {
                                    "Activate"
                                },
                                cx,
                                move |s, w, cx| {
                                    s.hub_write(
                                        Method::PATCH,
                                        route.clone(),
                                        Some(json!({"environment_id":(!active).then_some(&eid)})),
                                        w,
                                        cx,
                                    )
                                },
                            )),
                    ),
                )
            }
            return d.child(clear("delete", root, space, cx));
        }
        d = d.child(
            row()
                .flex_wrap()
                .child(link("new-folder", "+ Folder", cx, |s, w, cx| {
                    s.collection_settings("folders", json!({}), w, cx)
                }))
                .children(array(b, "folders").iter().enumerate().map(|(i, v)| {
                    let folder = v.clone();
                    link(("folder", i), folder_name(b, v), cx, move |s, w, cx| {
                        s.collection_settings("folders", folder.clone(), w, cx)
                    })
                })),
        );
        if self.feedback(Http).is_object() {
            d = d.child(response(
                self.feedback(Http),
                self.hub.tools.pages.raw_http,
                0,
                cx,
            ))
        }
        for (i, r) in array(b, "requests").iter().enumerate() {
            let id = string(r, "id");
            if !valid(&id) {
                continue;
            }
            let path = format!("http/requests/{id}");
            let old = r.clone();
            let request = r.clone();
            d = d.child(
                card()
                    .child(
                        row()
                            .child(chip(string(r, "method"), GREEN))
                            .child(label(title(r)).flex_1())
                            .child(link(
                                ("inherit", i),
                                "Folder & defaults…",
                                cx,
                                move |s, w, cx| s.request_folder(request.clone(), w, cx),
                            ))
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
                                        safe_url(field(r, "url"))
                                    ),
                                    Method::POST,
                                    format!("{path}/run"),
                                    None,
                                )
                                .primary(),
                            )
                            .child(clear(("delete", i), path, r, cx)),
                    )
                    .child(muted(safe_url(field(r, "url"))).truncate()),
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
                        .child(self.page_heading(Desktops, cx))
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

#[cfg(test)]
#[core::prelude::v1::test]
fn blank_credential_keeps_secret_references_only_for_the_same_scheme() {
    let old = json!({"type":"bearer","token":"{{API_TOKEN}}","extension":"future"});
    let mut values = Values::from([
        ("Authentication", "bearer".into()),
        ("Credential · blank keeps existing", String::new()),
    ]);
    assert_eq!(request_auth(&old, &values).unwrap(), old);
    values.insert("Authentication", "none".into());
    assert_eq!(request_auth(&old, &values).unwrap(), json!({"type":"none"}));
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn request_editor_keeps_short_timeouts_and_defaults(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    cx.open_window(size(px(960.), px(720.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            for (request, expected) in [
                (Value::Null, "30000"),
                (json!({"id":"existing","timeout_ms":250}), "250"),
            ] {
                s.request_form(request, w, cx);
                assert_eq!(
                    s.hub.tools.form.as_ref().unwrap().line("Timeout · ms", cx),
                    expected
                );
            }
        });
        gpui_component::Root::new(ws, w, cx)
    });
}
