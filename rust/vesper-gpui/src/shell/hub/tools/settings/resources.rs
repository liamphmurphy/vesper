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
        let persona = (page == "personas").then(|| {
            json!({
                "id": old["id"], "character_svg": old["character_svg"]
            })
        });
        self.form(
            format!("{} {}", if create { "New" } else { "Edit" }, r.title),
            if persona.is_some() && !create {
                "Save changes"
            } else {
                "Save"
            },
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
        );
        if let Some(portrait) = persona
            && let Some(form) = &mut self.hub.tools.form
        {
            form.persona = Some(PersonaEditor::new(form, portrait, w, cx));
        }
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
        let focus = self
            .hub
            .tools
            .prefs
            .target
            .as_ref()
            .and_then(|t| t.memory_focus_id.as_deref());
        let entries = if let Some(id) = focus {
            d = stack().gap_3().child(link(
                "all-memories",
                "‹ All saved memories",
                cx,
                |s, w, cx| {
                    s.settings_page("memory", w, cx);
                },
            ));
            let item = self.hub.data("Linked memory");
            if item["id"] != id {
                return d.child(meta(if self.hub.pending.contains_key("Linked memory") {
                    "Opening memory…"
                } else {
                    "This memory is unavailable."
                }));
            }
            std::slice::from_ref(item)
        } else {
            self.hub.rows(r.key, r.list)
        };
        let mut visible = false;
        for (i, v) in entries.iter().enumerate() {
            let title = string(v, r.fields[0].1);
            if focus.is_none() && !self.matches_setting(&title, cx) {
                continue;
            }
            let id = string(v, "id");
            if !valid(&id) {
                continue;
            }
            let base = format!("{}/{id}", r.path);
            let old = v.clone();
            let header = row()
                .child(label(title.clone()).flex_1())
                .child(link(("edit", i), "Edit", cx, move |s, w, cx| {
                    s.resource_form(page, old.clone(), w, cx)
                }))
                .child(remove_button(i, base, title, cx));
            let mut c = card().child(header);
            for k in ["type", "summary", "body", "space_name"] {
                if !field(v, k).is_empty() {
                    c = c.child(muted(string(v, k)).when(focus.is_none(), |d| d.truncate()))
                }
            }
            visible = true;
            d = d.child(c)
        }
        if !visible {
            let message = if self.hub.rows(r.key, r.list).is_empty() {
                "Save a preference or fact you want Vesper to remember across chats."
            } else {
                "No matches. Try a shorter name or clear the filter."
            };
            d = d.child(card().child(muted(message)));
        }
        d
    }
    pub(super) fn secret_form(
        &mut self,
        title: &str,
        initial_name: &str,
        path: &'static str,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        const HOSTS: &str = "Allowed hosts · comma separated";
        let api = path == "api-secrets";
        let mut fields = vec![item("Name", initial_name), Field("Value", String::new(), 0)];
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
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn missing_allowed_hosts_keeps_secret_in_the_editor(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    cx.open_window(size(px(900.), px(750.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.secret_form("API secrets", "", "api-secrets", w, cx);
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
