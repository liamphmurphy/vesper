use super::*;
struct Resource {
    title: &'static str,
    key: &'static str,
    list: &'static str,
    path: &'static str,
    fields: &'static [(&'static str, &'static str, usize)],
}
fn resource(page: &str) -> Resource {
    match page {
        "personas" => Resource {
            title: "persona",
            key: "Personas",
            list: "personas",
            path: "personas",
            fields: &[
                ("Name", "name", 1),
                ("Tone", "tone", 1),
                ("Color", "color", 1),
                ("Instructions", "custom_instructions", 5),
                ("Harness", "default_harness", 1),
                ("Model", "default_model", 1),
                ("Reasoning effort", "default_effort", 1),
                ("Repositories · comma separated", "repos", 2),
            ],
        },
        "memory" => Resource {
            title: "memory",
            key: "Memory",
            list: "memories",
            path: "memories",
            fields: &[
                ("Title", "title", 1),
                ("Type", "type", 1),
                ("Summary", "summary", 2),
                ("Body", "body", 5),
                ("Tags · comma separated", "tags", 1),
            ],
        },
        "prompt-templates" => Resource {
            title: "template",
            key: "Templates",
            list: "templates",
            path: "prompt-templates",
            fields: &[
                ("Title", "title", 1),
                ("Slash command", "slug", 1),
                ("Description", "description", 1),
                ("Template persona", "persona_id", 1),
                ("Template space", "space_id", 1),
                ("Prompt", "body", 6),
            ],
        },
        "connectors" => Resource {
            title: "connector",
            key: "Connectors",
            list: "connectors",
            path: "connectors",
            fields: &[
                ("Name", "name", 1),
                ("Remote URL", "url", 1),
                ("Bearer token · optional", "token", 0),
            ],
        },
        _ => Resource {
            title: "provider",
            key: "Providers",
            list: "providers",
            path: "local-models/providers",
            fields: &[
                ("Name", "name", 1),
                (
                    "Kind · ollama, mlx, openai_compat, apple_foundation",
                    "kind",
                    1,
                ),
                ("Base URL", "base_url", 1),
                ("Default model", "default_model", 1),
                ("Fast model", "fast_model", 1),
                ("Deep model", "deep_model", 1),
                ("API key · optional", "api_key", 0),
            ],
        },
    }
}
fn update(path: &str, v: &Value) -> Value {
    if path.starts_with("connectors/") || path.starts_with("personas/") {
        json!({"revision":v["revision"]})
    } else {
        json!({})
    }
}
impl Workspace {
    pub(in crate::shell::hub::tools) fn resource_form(
        &mut self,
        page: &'static str,
        old: Value,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let r = resource(page);
        let create = old.is_null();
        let path = if create {
            r.path.to_owned()
        } else {
            format!("{}/{}", r.path, field(&old, "id"))
        };
        let mut fields = vec![];
        for &(name, key, rows) in r.fields {
            if !create && page == "connectors" && key == "url" {
                continue;
            }
            let initial = match key {
                "tags" | "repos" => lines(&old, key).join(", "),
                "tone" if create => "neutral".into(),
                "color" if create => "#548bff".into(),
                "type" if create => "fact".into(),
                "kind" if create => "ollama".into(),
                _ if rows == 0 => String::new(),
                _ => string(&old, key),
            };
            fields.push(Field(name, initial, rows))
        }
        self.form(
            format!("{} {}", if create { "New" } else { "Edit" }, r.title),
            "Save",
            fields,
            w,
            cx,
            move |s, values, w, cx| {
                let mut data = update(&path, &old);
                for &(name, key, rows) in r.fields {
                    let Some(value) = values.get(name) else {
                        continue;
                    };
                    if matches!(key, "name" | "title" | "slug" | "url")
                        || page == "prompt-templates" && key == "body"
                    {
                        required(value)?;
                    }
                    if rows == 0 && value.is_empty() {
                        continue;
                    }
                    if key == "tone"
                        && !matches!(
                            value.as_str(),
                            "neutral" | "friendly" | "concise" | "formal" | "playful"
                        )
                    {
                        return Err("Use neutral, friendly, concise, formal or playful.".into());
                    }
                    if page == "prompt-templates" && matches!(key, "persona_id" | "space_id") {
                        data[key] = json!((!value.is_empty()).then_some(value));
                    } else if matches!(key, "repos" | "tags") {
                        data[key] = json!(parts(value))
                    } else if !create || !value.is_empty() {
                        data[key] = json!(value)
                    }
                }
                if page == "connectors" && create {
                    data["auth_kind"] = json!(if data["token"].is_string() {
                        "token"
                    } else {
                        "none"
                    });
                    data["kind"] = json!("remote_http")
                }
                s.hub_write(
                    if create { Method::POST } else { Method::PATCH },
                    path.clone(),
                    Some(data),
                    w,
                    cx,
                );
                Ok(())
            },
        )
    }
    pub(super) fn resource_list(&self, page: &'static str, cx: &Cx) -> Div {
        let r = resource(page);
        let mut d = stack().gap_3().child(
            row()
                .child(muted(format!("{} saved", self.hub.rows(r.key, r.list).len())).flex_1())
                .child(
                    link("add", format!("+ New {}", r.title), cx, move |s, w, cx| {
                        s.resource_form(page, Value::Null, w, cx)
                    })
                    .primary(),
                ),
        );
        let mut visible = false;
        for (i, v) in self.hub.rows(r.key, r.list).iter().enumerate() {
            let title = string(v, r.fields[0].1);
            if !self.matches_setting(&title, cx) {
                continue;
            }
            let id = string(v, "id");
            if !valid(&id) {
                continue;
            }
            let base = format!("{}/{id}", r.path);
            let old = v.clone();
            let mut header = row()
                .when(page == "personas", |b| b.child(character::badge(&title, v)))
                .child(label(title.clone()).flex_1())
                .when(v["is_default"] == true, |v| v.child(chip("Default", BLUE)))
                .child(link(("edit", i), "Edit", cx, move |s, w, cx| {
                    s.resource_form(page, old.clone(), w, cx)
                }));
            let delete = if page == "personas" {
                format!("{base}?revision={}", n(v, "revision"))
            } else {
                base.clone()
            };
            header = header.child(remove_button(i, delete, title, cx));
            let mut c = card().child(header);
            if page == "prompt-templates" {
                let persona = self
                    .hub
                    .rows("Personas", "personas")
                    .iter()
                    .find(|p| p["id"] == v["persona_id"])
                    .map(|p| string(p, "name"))
                    .unwrap_or_else(|| {
                        if v["persona_id"].is_string() {
                            "Restricted persona".into()
                        } else {
                            "All personas".into()
                        }
                    });
                let space = self
                    .spaces
                    .iter()
                    .find(|s| v["space_id"] == s.id)
                    .map(|s| s.name.clone())
                    .unwrap_or_else(|| {
                        if v["space_id"].is_string() {
                            "Restricted Space".into()
                        } else {
                            "All Spaces".into()
                        }
                    });
                c = c
                    .child(
                        row()
                            .flex_wrap()
                            .child(chip(persona, BLUE))
                            .child(chip(space, GREEN)),
                    )
                    .child(
                        div().child(
                            field(v, "body")
                                .lines()
                                .take(5)
                                .collect::<Vec<_>>()
                                .join("\n"),
                        ),
                    );
            }
            let detail: &[&str] = match page {
                "prompt-templates" => &["slug", "description"],
                "personas" => &["tone", "custom_instructions"],
                "memory" => &["type", "summary", "body", "space_name"],
                "connectors" => &["kind", "status", "runtime_state", "last_error"],
                "local-models" => &["kind", "base_url", "last_error"],
                _ => &["slug", "description", "body"],
            };
            for &k in detail {
                if !field(v, k).is_empty() {
                    c = c.child(muted(string(v, k)).truncate())
                }
            }
            let mut actions = row().flex_wrap();
            if page == "personas" {
                if v["is_default"] != true {
                    let path = format!("{base}/default");
                    actions =
                        actions.child(link(("default", i), "Set default", cx, move |s, w, cx| {
                            s.hub_write(Method::POST, path.clone(), None, w, cx)
                        }))
                }
                let policy = crate::shell::spaces::gate_policy(v);
                let current = field(&policy, "preset");
                let mut gates = row()
                    .flex_wrap()
                    .child(label(format!("PR gates · {current}")));
                for name in ["off", "fast", "standard", "strict"] {
                    let path = base.clone();
                    let body = json!({"revision":v["revision"],"pr_gates":crate::shell::spaces::gate_preset(name)});
                    gates=gates.child(tab(format!("persona-gates-{i}-{name}"),name,current==name).disabled(self.hub.busy||current==name).on_click(cx.listener(move|s,_,_,cx|{
                        s.ask(format!("Replace this persona’s PR checks and limits with the {name} preset? Space rules are unchanged."),Method::PATCH,path.clone(),Some(body.clone()),cx)
                    })));
                }
                c = c
                    .child(gates)
                    .child(muted(
                        "Applies to this persona. A Space may also require checks.",
                    ))
                    .child(self.persona_defaults(v, cx));
                for (key, name) in [
                    ("in_chat_list", "Chat switcher and @ menu"),
                    ("suggest_followups", "Follow-up prompts"),
                    ("code_mode", "Code Mode"),
                    ("code", "Repository access"),
                    ("images", "Images"),
                    ("svg", "Render SVG"),
                    ("personas", "Propose personas"),
                    ("workflows", "Propose workflows"),
                    ("connectors", "Propose connectors"),
                ] {
                    let (on, body) =
                        if matches!(key, "in_chat_list" | "suggest_followups" | "code_mode") {
                            let on = v[key].as_bool().unwrap_or(key == "in_chat_list");
                            (on, json!({"revision":v["revision"],(key):!on}))
                        } else {
                            let mut capabilities = v["capabilities"].clone();
                            if !capabilities.is_object() {
                                continue;
                            }
                            let on = capabilities[key] == true;
                            capabilities[key] = json!(!on);
                            (
                                on,
                                json!({"revision":v["revision"],"capabilities":capabilities}),
                            )
                        };
                    let path = base.clone();
                    actions = actions.child(
                        tab(
                            (name, i),
                            format!("{}{}", if on { "✓ " } else { "" }, name),
                            on,
                        )
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.ask(
                                format!(
                                    "{} {name} for this persona?",
                                    if on { "Disable" } else { "Enable" }
                                ),
                                Method::PATCH,
                                path.clone(),
                                Some(body.clone()),
                                cx,
                            )
                        })),
                    )
                }
                let voice = v["voice"].clone();
                let rev = n(v, "revision");
                let path = base.clone();
                actions = actions.child(link(("voice", i), "Voice…", cx, move |s, w, cx| {
                    let path = path.clone();
                    s.form(
                        "Persona voice",
                        "Save",
                        vec![
                            item("Mode", field(&voice, "mode")),
                            item("Voice", field(&voice, "name")),
                            area("Style", field(&voice, "style")),
                        ],
                        w,
                        cx,
                        move |s, f, w, cx| {
                            s.hub_write(
                                Method::PATCH,
                                path.clone(),
                                Some(json!({"revision":rev,"voice_mode":f["Mode"],"voice_name":f["Voice"],"voice_style":f["Style"]})),
                                w,
                                cx,
                            );
                            Ok(())
                        },
                    )
                }))
            }
            if matches!(page, "connectors" | "local-models") {
                let op = if page == "connectors" {
                    "test"
                } else {
                    "probe"
                };
                let path = format!("{base}/{op}");
                actions = actions.child(link(
                    ("probe", i),
                    "Test connection",
                    cx,
                    move |s, w, cx| s.hub_write(Method::POST, path.clone(), None, w, cx),
                ));
                if page == "connectors" {
                    c = c.child(self.connector_policies(v, cx));
                    for (j, person) in self.hub.rows("Personas", "personas").iter().enumerate() {
                        let mut ids = lines(v, "persona_ids");
                        let id = string(person, "id");
                        let on = ids.contains(&id);
                        if on {
                            ids.retain(|a| *a != id)
                        } else {
                            ids.push(id)
                        }
                        let path = base.clone();
                        let data = json!({"revision":v["revision"],"persona_ids":ids});
                        let name = string(person, "name");
                        actions = actions.child(
                            tab(
                                (SharedString::from(format!("allow-{i}")), j),
                                format!("{}{}", if on { "✓ " } else { "" }, name),
                                on,
                            )
                            .on_click(cx.listener(
                                move |s, _, _, cx| {
                                    s.ask(
                                        format!(
                                            "{} connector access for {name}?",
                                            if on { "Remove" } else { "Allow" }
                                        ),
                                        Method::PATCH,
                                        path.clone(),
                                        Some(data.clone()),
                                        cx,
                                    )
                                },
                            )),
                        )
                    }
                } else {
                    c = c.child(self.local_tiers(v, cx));
                    for (k, title) in [
                        ("enabled", "Enabled"),
                        ("auto_fallback", "Offline fallback"),
                        ("background_tasks_local", "Local background tasks"),
                    ] {
                        let on = v[k] == true;
                        let path = base.clone();
                        actions = actions.child(tab((k, i), title, on).on_click(cx.listener(
                            move |s, _, _, cx| {
                                s.ask(
                                    format!("{} {title}?", if on { "Disable" } else { "Enable" }),
                                    Method::PATCH,
                                    path.clone(),
                                    Some(json!({(k):!on})),
                                    cx,
                                )
                            },
                        )))
                    }
                }
            }
            visible = true;
            d = d.child(c.child(actions))
        }
        if !visible {
            let message = if !self.hub.rows(r.key, r.list).is_empty() {
                "No matches. Try a shorter name or clear the filter."
            } else {
                match page {
                    "personas" => "Create a persona to give a chat its own instructions and tools.",
                    "memory" => {
                        "Save a preference or fact you want Vesper to remember across chats."
                    }
                    "prompt-templates" => {
                        "Save a prompt you reuse so you can start a chat with it."
                    }
                    "connectors" => {
                        "Add a connector to give selected personas access to a service."
                    }
                    _ => "Add a local model, then test the connection before using it in a chat.",
                }
            };
            d = d.child(card().child(muted(message)));
        }
        if page == "connectors" {
            for host in self.hub.rows("Plugin hosts", "hosts") {
                d = d.child(setting(field(host, "name"), string(host, "status")))
            }
        }
        d
    }
    fn secret_form(&mut self, title: &str, path: &'static str, w: &mut Window, cx: &mut Cx) {
        const HOSTS: &str = "Allowed hosts · comma separated";
        let api = path == "api-secrets";
        let mut fields = vec![item("Name", ""), Field("Value", String::new(), 0)];
        if api {
            fields.push(item(HOSTS, ""));
        }
        self.form(
            format!("Save to server · {title}"),
            "Save secret",
            fields,
            w,
            cx,
            move |s, v, w, cx| {
                let mut body = json!({"name":v["Name"].trim(),"value":v["Value"].trim()});
                if api {
                    body["allowed_hosts"] = json!(parts(&v[HOSTS]));
                    body["placement"] = json!("bearer");
                    body["read_policy"] = json!("ask");
                    body["write_policy"] = json!("ask");
                }
                s.hub_write(
                    if api { Method::POST } else { Method::PUT },
                    path.into(),
                    Some(body),
                    w,
                    cx,
                );
                Ok(())
            },
        );
        if let Some(f) = &mut self.hub.tools.form {
            f.validate = Some(|name, value| match name {
                "Name" if value.trim().is_empty() => Some("Enter a name for this secret."),
                "Value" if value.trim().is_empty() => Some("Enter the secret value."),
                HOSTS if parts(value).is_empty() => {
                    Some("Enter at least one allowed host, such as api.example.com.")
                }
                _ => None,
            });
            for (_, editor) in &f.fields {
                if let Editor::Line(input) = editor {
                    cx.observe(input, |_, _, cx| cx.notify()).detach();
                }
            }
        }
    }

    pub(super) fn credentials(&self, cx: &Cx) -> Div {
        let mut d = stack().gap_3();
        for (j, (title, key, path)) in [
            ("Harness credentials", "Credentials", "secrets"),
            ("API secrets", "API secrets", "api-secrets"),
        ]
        .into_iter()
        .enumerate()
        {
            let mut c = card().child(
                row().child(label(title).flex_1()).child(
                    link(("secret", j), "Add…", cx, move |s, w, cx| {
                        s.secret_form(title, path, w, cx)
                    })
                    .disabled(self.hub.data(key)["key_configured"] != true),
                ),
            );
            if self.hub.data(key)["key_configured"] == false {
                c = c.child(muted(
                    "The server needs an encryption key before it can store credentials.",
                ))
            }
            for (i, v) in self.hub.rows(key, "secrets").iter().enumerate() {
                c = c.child(
                    row()
                        .child(setting(
                            field(v, "name"),
                            lines(v, "allowed_hosts").join(", "),
                        ))
                        .child(remove_button(
                            i * 2 + j,
                            format!("{path}/{}", field(v, "id")),
                            string(v, "name"),
                            cx,
                        )),
                )
            }
            d = d.child(c)
        }
        d
    }
    pub(super) fn repo_settings(&self, cx: &Cx) -> Div {
        let mut d = stack().gap_3();
        let mut add = row().flex_wrap().child(label("GitHub sources").flex_1());
        for (kind, title) in [
            ("repository", "Repository"),
            ("organization", "Organization"),
        ] {
            add = add.child(link(kind, format!("+ {title}"), cx, move |s, w, cx| {
                s.form(
                    format!("Add {title}"),
                    "Add",
                    vec![item("Owner or owner/repository", "")],
                    w,
                    cx,
                    move |s, v, w, cx| {
                        let name = required(&v["Owner or owner/repository"])?;
                        s.hub_write(
                            Method::PUT,
                            "repositories/sources".into(),
                            Some(json!({"kind":kind,"name":name})),
                            w,
                            cx,
                        );
                        Ok(())
                    },
                )
            }))
        }
        d = d.child(add);
        for (i, source) in self
            .hub
            .data("Sources")
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let data = source.clone();
            let name = string(source, "name");
            d = d.child(
                row()
                    .child(setting(&name, string(source, "kind")))
                    .child(link(
                        ("remove-source", i),
                        "Remove…",
                        cx,
                        move |s, _, cx| {
                            s.ask(
                                format!("Remove {name} from repository sources?"),
                                Method::DELETE,
                                "repositories/sources".into(),
                                Some(data.clone()),
                                cx,
                            )
                        },
                    )),
            )
        }
        // A missing policy response must never silently reset automatic push consent.
        for (i, policy) in self.hub.rows("Policies", "policies").iter().enumerate() {
            let name = string(policy, "repository");
            if name.is_empty() || !self.matches_setting(&name, cx) {
                continue;
            }
            let policy = json!({"repository":name,"auto_push":policy["auto_push"],"gate_storage":policy["gate_storage"]});
            let mut actions = row().flex_wrap().child(muted("Gate storage"));
            for (k, title) in [
                ("unset", "Ask first"),
                ("repo", "In repo"),
                ("vesper", "In Vesper"),
            ] {
                let mut data = policy.clone();
                data["gate_storage"] = json!(k);
                actions = actions.child(tab((k, i), title, policy["gate_storage"] == k).on_click(
                    cx.listener(move |s, _, _, cx| {
                        s.ask(
                            format!("Use {title} for {}?", field(&data, "repository")),
                            Method::PUT,
                            "repository-push-policies".into(),
                            Some(data.clone()),
                            cx,
                        )
                    }),
                ))
            }
            let auto = policy["auto_push"] == true;
            let data = json!({"repository":name,"auto_push":!auto});
            d = d.child(
                card()
                    .child(row().child(label(name.clone()).flex_1()).child(link(
                        ("auto", i),
                        if auto {
                            "Auto-push on"
                        } else {
                            "Ask before push"
                        },
                        cx,
                        move |s, _, cx| {
                            s.ask(
                                format!(
                                    "{} automatic pushes to {name}?",
                                    if auto { "Disable" } else { "Enable" }
                                ),
                                Method::PUT,
                                "repository-push-policies".into(),
                                Some(data.clone()),
                                cx,
                            )
                        },
                    )))
                    .child(actions),
            )
        }
        d
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn missing_allowed_hosts_keeps_secret_in_the_editor(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    cx.open_window(size(px(900.), px(750.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.secret_form("API secrets", "api-secrets", w, cx);
            let f = s.hub.tools.form.as_ref().unwrap();
            for ((_, e), text) in f.fields.iter().zip(["Example", "fixture", " , "]) {
                let Editor::Line(i) = e else { panic!() };
                i.update(cx, |input, cx| input.set_value(text, w, cx));
            }
            s.submit_form(w, cx);
            let f = s.hub.tools.form.as_ref().unwrap();
            assert!(f.error.is_none() && f.key.is_none());
            assert_eq!(f.invalid, Some("Allowed hosts · comma separated"));
            assert_eq!(f.line("Name", cx), "Example");
            assert_eq!(f.line("Value", cx), "fixture");
            let Editor::Line(input) = &f.fields[2].1 else {
                panic!()
            };
            assert!(input.read(cx).focus_handle(cx).is_focused(w));
        });
        gpui_component::Root::new(ws, w, cx)
    });
}
