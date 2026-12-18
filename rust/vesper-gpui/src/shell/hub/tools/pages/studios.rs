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

pub(in crate::shell::hub::tools) mod collections;
use collections::*;
mod response;
pub(super) use response::ResponseView;
use response::response;

fn active_environment(bundle: &Value) -> Option<&Value> {
    let id = bundle["workspace"]["active_environment_id"].as_str()?;
    array(bundle, "environments")
        .iter()
        .find(|env| env["id"] == id)
}

// Preview the origin only. Never interpolate secret references or expose
// userinfo, paths or query values from environment variables.
fn destination(bundle: &Value, raw: &str) -> String {
    let env = active_environment(bundle);
    let name = env.map(title).unwrap_or_else(|| {
        if bundle["workspace"]["active_environment_id"].is_string() {
            "Unknown environment".into()
        } else {
            "No environment".into()
        }
    });
    if !raw.contains("{{")
        && let Ok(url) = url::Url::parse(raw)
        && matches!(url.scheme(), "http" | "https")
    {
        return format!("{name} · {}", safe_url(raw));
    }
    let mut resolved = String::new();
    let mut rest = raw;
    while let Some((prefix, token)) = rest.split_once("{{") {
        resolved.push_str(prefix);
        let Some((key, suffix)) = token.split_once("}}") else {
            return format!("{name} · Unresolved destination");
        };
        let variable = array(&bundle["workspace"], "default_vars")
            .iter()
            .chain(env.into_iter().flat_map(|e| array(e, "variables")))
            .rev()
            .find(|v| v["enabled"] == true && field(v, "key").trim() == key.trim());
        let Some(var) =
            variable.filter(|v| field(v, "secret_handle").is_empty() && !protected(key.trim()))
        else {
            return format!("{name} · Unresolved destination");
        };
        resolved.push_str(field(var, "value"));
        rest = suffix;
    }
    resolved.push_str(rest);
    let origin = url::Url::parse(&resolved)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_else(|| "Unresolved destination".into());
    format!("{name} · {origin}")
}

// Only send row versions. Variables and request bodies stay out of the review metadata.
fn run_versions(bundle: &Value, request: &Value, env: &Value) -> Value {
    let folders = array(bundle, "folders")
        .iter()
        .map(|f| (string(f, "id"), f["updated_at"].clone()))
        .collect::<serde_json::Map<_, _>>();
    let environment = array(bundle, "environments")
        .iter()
        .find(|e| e["id"] == *env)
        .map(|e| &e["updated_at"]);
    json!({"workspace":bundle["workspace"]["updated_at"],"request":request["updated_at"],"environment":environment,"folders":folders})
}

fn send_prompt(bundle: &Value, request: &Value) -> String {
    format!(
        "Send {} “{}” once? {}",
        field(request, "method"),
        title(request),
        destination(bundle, field(request, "url"))
    )
}

impl Workspace {
    pub(in crate::shell::hub) fn http_send_current(
        &self,
        path: &str,
        prompt: &str,
        body: Option<&Value>,
    ) -> bool {
        let Some(id) = path
            .strip_prefix("http/requests/")
            .and_then(|path| path.strip_suffix("/run"))
        else {
            return true;
        };
        let bundle = self.hub.data("Collection");
        body.is_some_and(|b| b["environment_id"] == bundle["workspace"]["active_environment_id"])
            && array(bundle, "requests")
                .iter()
                .any(|r| r["id"] == id && send_prompt(bundle, r) == prompt)
    }

    pub(in crate::shell::hub::tools) fn http_draft_target(
        &self,
        url: &str,
        environment: Option<&str>,
    ) -> String {
        let bundle = self.hub.data("Collection");
        if let Some(id) = environment {
            let Some(env) = array(bundle, "environments").iter().find(|e| e["id"] == id) else {
                return "Environment unavailable".into();
            };
            destination(
                &json!({"workspace":{"active_environment_id":id,"default_vars":bundle["workspace"]["default_vars"]},"environments":[env]}),
                url,
            )
        } else {
            destination(bundle, url)
        }
    }
    pub(in crate::shell::hub::tools) fn draft_execution(&self, v: &Value, cx: &Cx) -> Div {
        response(v, &self.hub.tools.pages, 0, cx)
    }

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
        let reviewed = self.hub.data("Collection").clone();
        let request_id = id.to_owned();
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
                "params": request_pairs(&f["Parameters"], &v, "params")?,
                "headers": request_pairs(&f["Headers"], &v, "headers")?,
                "body": f["Body"],
                "body_mode": f["Body mode"],
                "timeout_ms": timeout,
                "auth": request_auth(&v["auth"], f)?,
                "body_form": request_pairs(&f["Form data"], &v, "body_form")?,
                "follow_redirects": f["Follow redirects"] == "Yes"
            });
            for key in ["folder_id", "sort_order"] {
                if !v[key].is_null() {
                    data[key] = v[key].clone()
                }
            }
            if let Some(choice) = f.get("Send draft")
                && method == Method::PUT
            {
                let bundle = s.hub.data("Collection");
                if bundle!=&reviewed{return Err("The workspace changed. Review the request and environment again.".into())}
                let environment = if choice.is_empty() {
                    bundle["workspace"]["active_environment_id"].clone()
                } else {
                    if !array(bundle, "environments")
                        .iter()
                        .any(|e| e["id"] == choice.as_str())
                    {
                        return Err("Choose an available environment.".into());
                    }
                    json!(choice)
                };
                s.hub_write(
                    Method::POST,
                    format!("{path}/run"),
                    Some(json!({"override":data,"environment_id":environment,"expected_versions":run_versions(bundle,&v,&environment)})),
                    w,
                    cx,
                );
            } else {
                s.hub_write(method.clone(), path.clone(), Some(data), w, cx);
            }
            Ok(())
        });
        if let Some(f) = &mut self.hub.tools.form {
            f.request_id = request_id;
        }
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
                d = d.child(response(v, &self.hub.tools.pages, idx, cx))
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
            let warning = format!(
                "Delete “{}” and all its contents? This permanently removes {} folders, {} requests, {} environments and all execution history.",
                title(space),
                array(b, "folders").len(),
                array(b, "requests").len(),
                array(b, "environments").len()
            );
            return d.child(
                link("delete", "Delete workspace…", cx, move |s, w, cx| {
                    let path = format!("/api/v1/{root}");
                    s.show_sheet(
                        Sheet::new("Delete HTTP workspace?", warning.clone()).action(
                            "Delete workspace",
                            move |s, _, w, cx| {
                                s.sheet_request(
                                    Method::DELETE,
                                    path.clone(),
                                    None,
                                    w,
                                    cx,
                                    |s, _, w, cx| {
                                        s.close_sheet(cx);
                                        s.open_page(Http, "", w, cx);
                                    },
                                );
                                Ok(())
                            },
                        ),
                        w,
                        cx,
                    );
                })
                .text_color(rgb(RED)),
            );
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
            d = d.child(response(self.feedback(Http), &self.hub.tools.pages, 0, cx))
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
                            .flex_wrap()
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
                                    send_prompt(b, r),
                                    Method::POST,
                                    format!("{path}/run"),
                                    Some(json!({"environment_id":space["active_environment_id"],"expected_versions":run_versions(b,r,&space["active_environment_id"])})),
                                )
                                .primary(),
                            )
                            .child(clear(("delete", i), path, r, cx)),
                    )
                    .child(label(destination(b, field(r, "url")))),
            )
        }
        d
    }
    pub(super) fn new_desktop(&mut self, w: &mut Window, cx: &mut Cx) {
        let f = vec![
            item("Name", ""),
            item("Mode · desktop or terminal", "desktop"),
            item("CPUs", "2"),
            item("Memory · MB", "4096"),
            item("Nix packages · comma separated", ""),
        ];
        self.form("New Linux desktop", "Create", f, w, cx, |s, f, w, cx| {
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
                            link("new", "+ Desktop", cx, Self::new_desktop)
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
        let mut mode = row().flex_wrap().child(label("Agent access"));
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
                    format!("{} · {text}", title(v)),
                    Method::PATCH,
                    format!("{path}/control"),
                    Some(json!({"control_mode":key})),
                )
                .when(v["control_mode"] == key, |b| {
                    b.bg(rgb(hig::SELECTED)).text_color(rgb(BLUE))
                })
                .disabled(v["control_mode"] == key),
            )
        }
        d = d
            .child(
                row()
                    .flex_wrap()
                    .child(title_text(title(v)).flex_1().min_w(rems(10.)))
                    .map(|r| self.console_actions(r, cx))
                    .child(link("desktop-more", "More…", cx, |s, _, _| {
                        s.hub.tools.pages.desktop_more = !s.hub.tools.pages.desktop_more
                    })),
            )
            .child(muted(format!(
                "{} · {} CPUs · {} MB · {} × {} · {}",
                field(v, "os"),
                n(v, "cpus"),
                n(v, "memory_mb"),
                n(v, "width"),
                n(v, "height"),
                field(v, "state")
            )))
            .when(!field(v, "error").is_empty(), |d| {
                d.child(muted(string(v, "error")))
            })
            .child(self.console_panel(cx))
            .child(mode.child(meta(match field(v, "control_mode") {
                "you" => "Only you can see and control this desktop.",
                "watch" => "The agent can see this desktop. You control it.",
                "co_pilot" => "The agent can see and control this desktop.",
                _ => "Access unknown",
            })));
        if !self.hub.tools.pages.desktop_more && v["state"] == "running" {
            return d;
        }
        d = d.child(actions).child(self.preview_card(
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
                    format!(
                        "Replace the current state of {} with snapshot {}?",
                        title(v),
                        title(snapshot)
                    ),
                    Method::POST,
                    format!("{path}/snapshots/{sid}/restore"),
                    None,
                )))
            }
        }
        d.child(clear("delete", path, v, cx))
    }
}
pub(super) fn s_form(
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

#[cfg(test)]
#[test]
fn destination_uses_active_environment_without_leaking_secrets() {
    let mut b = json!({"workspace":{"active_environment_id":"prod","default_vars":[{"enabled":true,"key":"base","value":"https://staging.test"}]},"environments":[{"id":"prod","name":"Production","variables":[{"enabled":true,"key":"base","value":"https://user:pw@example.org/private"}]}]});
    assert_eq!(
        destination(&b, "{{base}}/v1?key=secret"),
        "Production · https://example.org"
    );
    b["environments"][0]["variables"][0]["secret_handle"] = json!("private");
    assert_eq!(
        destination(&b, "{{base}}/v1"),
        "Production · Unresolved destination"
    );
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn draft_send_preserves_edits_for_resend(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let sends = Rc::new(std::cell::Cell::new(0));
    let saves = Rc::new(std::cell::Cell::new(0));
    let (sent, saved) = (sends.clone(), saves.clone());
    let handle = cx.open_window(size(px(1080.), px(845.)), |w, cx| {
        let client = crate::live::documents_fixture_result(
            cx,
            move |method, path, body| {
                if method == Method::POST {
                    assert_eq!(path, "/api/v1/http/requests/req/run");
                    assert_eq!(body["override"]["body"], "EDITED");
                    assert_eq!(body["environment_id"], if sent.get()==0 {"prod"}else{"stage"});
                    sent.set(sent.get() + 1);
                    if sent.get() == 2 {
                        return Err("offline");
                    }
                    return Ok(json!({"status_code":200,"response_body":"OK"}));
                }
                if method == Method::PUT {
                    assert_eq!(path, "/api/v1/http/requests/req");
                    assert_eq!(body["body"], "EDITED");
                    saved.set(saved.get() + 1);
                }
                Ok(json!({}))
            },
            |_| vec![],
        );
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.hub.appearance.still = true;
            s.open_page(Http, "demo", w, cx);
            s.client = Some(client);
            let bundle = json!({"workspace":{"active_environment_id":"prod"},"environments":[{"id":"stage","name":"Staging"},{"id":"prod","name":"Production"}]});
            s.hub.data.insert("Collection", bundle);
            let request = json!({"id":"req","method":"POST","url":"https://example.org",
                "name":"Test","body_mode":"text","body":"SAVED"});
            s.request_form(request, w, cx);
            for (k, e) in &s.hub.tools.form.as_ref().unwrap().fields {
                if *k == "Body"
                    && let Editor::Area(i) = e
                {
                    i.update(cx, |s, cx| s.set_value("EDITED", w, cx));
                }
            }
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    for attempt in 1..=3 {
        if attempt == 2 {
            ui.update(|_, cx| {
                ws.update(cx, |s, cx| {
                    s.hub.tools.form.as_mut().unwrap().request_environment = Some("stage".into());
                    assert_eq!(
                        s.hub.data("Collection")["workspace"]["active_environment_id"],
                        "prod"
                    );
                    cx.notify()
                })
            });
        }
        let pos = ui.debug_bounds("hub-Send without saving").unwrap().center();
        ui.simulate_click(pos, Default::default());
        ui.run_until_parked();
        assert_eq!(sends.get(), attempt);
        assert_eq!(saves.get(), 0);
        ui.read(|cx| {
            let s = ws.read(cx);
            let f = s.hub.tools.form.as_ref().expect("draft should remain open");
            if attempt == 2 {
                assert!(f.error.as_ref().unwrap().contains("offline"));
            } else {
                assert_eq!(f.execution.as_ref().unwrap()["status_code"], 200);
            }
            assert_ne!(s.hub.notice.as_deref(), Some("Saved"));
        });
    }
    let pos = ui.debug_bounds("hub-Save").unwrap().center();
    ui.simulate_click(pos, Default::default());
    ui.run_until_parked();
    assert_eq!(saves.get(), 1);
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn saved_request_rejects_changes_hidden_by_the_safe_summary(cx: &mut gpui::TestAppContext) {
    cx.update(gpui_component::init);
    cx.open_window(size(px(960.),px(730.)),|w,cx|{
        let ws=cx.new(|cx| Workspace::new(w,cx));
        ws.update(cx,|s,cx|{
            for url in ["https://example.org/a","{{origin}}/a"]{
                let request=json!({"id":"req","url":url,"method":"POST","name":"Publish","body":"before"});
                let bundle=json!({"workspace":{"active_environment_id":"prod"},"environments":[{"id":"prod","name":"Production"}],"requests":[request]});
                s.hub.data.insert("Collection",bundle.clone());
                s.ask(send_prompt(&bundle,&request),Method::POST,"http/requests/req/run".into(),Some(json!({"environment_id":"prod"})),cx);
                let changed=&mut s.hub.data.get_mut("Collection").unwrap()["requests"][0];
                if url.starts_with("{{"){changed["url"]=json!("{{origin}}/b");}else{changed["body"]=json!("after");}
                s.confirm_hub(w,cx);
                assert!(s.hub.notice.take().unwrap().contains("HTTP target changed"));
            }
        });
        gpui_component::Root::new(ws,w,cx)
    });
}
