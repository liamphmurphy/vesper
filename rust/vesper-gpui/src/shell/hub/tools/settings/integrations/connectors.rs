use super::*;

#[derive(Clone)]
pub(super) struct SetupDraft {
    editing_id: Option<String>,
    revision: i64,
    template: Option<Value>,
    auth_kind: &'static str,
    readonly: bool,
    show_custom_oauth: bool,
    space_ids: Vec<String>,
    name: Entity<InputState>,
    url: Entity<InputState>,
    token: Entity<InputState>,
    client_id: Entity<InputState>,
    client_secret: Entity<InputState>,
    scopes: Entity<InputState>,
    error: Option<String>,
}

fn normalize_url(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .trim_end_matches('/')
        .to_string()
}

fn strip_scheme(raw: &str) -> &str {
    raw.strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"))
        .unwrap_or(raw)
}

fn safe_https_url(raw: &str) -> Option<String> {
    let parsed = url::Url::parse(raw.trim()).ok()?;
    (parsed.scheme() == "https" && parsed.host().is_some()).then(|| parsed.to_string())
}

fn connector_visual(id_or_category: &str) -> (Glyph, u32) {
    match id_or_category.to_ascii_lowercase().as_str() {
        "github" => (Glyph::GitPullRequest, TEXT),
        "notion" | "docs" => (Glyph::BookOpen, TEXT),
        "linear" => (Glyph::Target, BLUE),
        "atlassian" | "planning" => (Glyph::Layers, BLUE),
        "sentry" | "observability" => (Glyph::Activity, RED),
        "stripe" | "payments" => (Glyph::DollarSign, hig::VIOLET),
        "supabase" => (Glyph::Database, GREEN),
        "cloudflare" => (Glyph::CloudUpload, hig::ORANGE),
        "google-drive" => (Glyph::FolderOpen, GREEN),
        "dev" => (Glyph::CodeXml, BLUE),
        _ => (Glyph::Plug, BLUE),
    }
}

fn auth_mode_badge(v: &Value) -> (&'static str, u32) {
    match field(v, "auth_mode") {
        "dcr" => ("OAuth 2.1", GREEN),
        "token" if field(v, "id") == "github" => ("Token / PAT", hig::ORANGE),
        "token" => ("API token", hig::ORANGE),
        "custom_oauth" => ("OAuth + App ID", BLUE),
        _ => match field(v, "auth_kind") {
            "oauth" if v["oauth_client_required"] == true => ("OAuth + App ID", BLUE),
            "oauth" => ("OAuth 2.1", GREEN),
            "token" => ("Token", hig::ORANGE),
            _ => ("No auth", MUTED),
        },
    }
}

fn auth_label(auth_kind: &str) -> &'static str {
    match auth_kind {
        "oauth" => "OAuth 2.1",
        "token" => "Token",
        _ => "No auth",
    }
}

fn catalog_group(preset: &Value) -> usize {
    if field(preset, "auth_mode") == "dcr" && preset["oauth_client_required"] != true {
        1
    } else if field(preset, "auth_kind") == "token" {
        2
    } else {
        3
    }
}

fn find_preset_for_connector<'a>(presets: &'a [Value], connector: &Value) -> Option<&'a Value> {
    let want = normalize_url(field(connector, "url"));
    if want.is_empty() {
        return None;
    }
    presets.iter().find(|p| {
        normalize_url(field(p, "url")) == want
            || (!field(p, "alt_readonly_url").is_empty()
                && normalize_url(field(p, "alt_readonly_url")) == want)
    })
}

fn space_summary(spaces: &[Value], ids: &[String]) -> String {
    if ids.is_empty() {
        return "All Spaces".into();
    }
    let names: Vec<String> = ids
        .iter()
        .map(|id| {
            spaces
                .iter()
                .find(|s| field(s, "id") == id)
                .map(|s| string(s, "name"))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "Restricted Space".into())
        })
        .collect();
    if names.len() == 1 {
        names[0].clone()
    } else {
        format!("{} Spaces", names.len())
    }
}

fn build_setup_payload(
    editing: bool,
    revision: i64,
    name: &str,
    url: &str,
    auth_kind: &str,
    token: &str,
    client_id: &str,
    client_secret: &str,
    scopes: &str,
    space_ids: &[String],
) -> Result<Value, String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 60 {
        return Err("Enter a name between 1 and 60 characters.".into());
    }
    let mut data = if editing {
        json!({ "revision": revision, "name": name })
    } else {
        let url = url.trim();
        if url.is_empty() {
            return Err("Enter the remote MCP server URL.".into());
        }
        json!({
            "name": name,
            "url": url,
            "kind": "remote_http",
            "auth_kind": auth_kind,
        })
    };
    if auth_kind == "token" {
        let token = token.trim();
        if !editing && token.is_empty() {
            return Err("Enter the API token for this connector.".into());
        }
        if !token.is_empty() {
            data["token"] = json!(token);
        }
    } else if auth_kind == "oauth" {
        let cid = client_id.trim();
        let csec = client_secret.trim();
        if cid.is_empty() && !csec.is_empty() {
            return Err("Enter the OAuth client ID before adding a client secret.".into());
        }
        if !editing || !cid.is_empty() {
            if !cid.is_empty() {
                data["oauth_client_id"] = json!(cid);
            }
        } else {
            data["oauth_client_id"] = json!("");
        }
        if !csec.is_empty() {
            data["oauth_client_secret"] = json!(csec);
        }
        let parsed_scopes = parts(scopes);
        if !parsed_scopes.is_empty() || editing {
            data["oauth_scopes"] = json!(parsed_scopes);
        }
    }
    data["space_ids"] = json!(space_ids);
    Ok(data)
}

impl Workspace {
    pub(super) fn open_connector_setup(
        &mut self,
        template: Option<Value>,
        existing: Option<Value>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let editing = existing.as_ref();
        let tpl = template.as_ref();
        let initial_name = editing
            .map(|v| string(v, "name"))
            .or_else(|| tpl.map(|v| string(v, "name")))
            .unwrap_or_default();
        let initial_url = editing
            .map(|v| string(v, "url"))
            .or_else(|| tpl.map(|v| string(v, "url")))
            .unwrap_or_default();
        let raw_auth = editing
            .map(|v| field(v, "auth_kind"))
            .or_else(|| tpl.map(|v| field(v, "auth_kind")))
            .unwrap_or("oauth");
        let auth_kind = match raw_auth {
            "token" => "token",
            "none" => "none",
            _ => "oauth",
        };
        let initial_client_id = editing
            .map(|v| string(v, "oauth_client_id"))
            .unwrap_or_default();
        let initial_scopes = editing
            .map(|v| lines(v, "oauth_scopes").join(", "))
            .filter(|s| !s.is_empty())
            .or_else(|| tpl.map(|v| lines(v, "default_scopes").join(", ")))
            .unwrap_or_default();
        let space_ids = editing.map(|v| lines(v, "space_ids")).unwrap_or_default();
        let readonly = editing.zip(tpl).is_some_and(|(e, t)| {
            let ro = field(t, "alt_readonly_url");
            !ro.is_empty() && normalize_url(field(e, "url")) == normalize_url(ro)
        });
        let show_custom_oauth = tpl.is_some_and(|t| t["oauth_client_required"] == true)
            || !initial_client_id.is_empty()
            || editing.is_some_and(|e| e["has_oauth_client_secret"] == true);

        let name = cx.new(|cx| {
            InputState::new(w, cx)
                .placeholder("Connector name")
                .default_value(initial_name)
        });
        let url = cx.new(|cx| {
            InputState::new(w, cx)
                .placeholder("https://mcp.example.com/mcp")
                .default_value(initial_url)
        });
        let token = cx.new(|cx| {
            InputState::new(w, cx)
                .masked(true)
                .placeholder(if editing.is_some() {
                    "Leave blank to keep existing token"
                } else {
                    "Paste API token or PAT"
                })
        });
        let client_id = cx.new(|cx| {
            InputState::new(w, cx)
                .placeholder("OAuth Client ID")
                .default_value(initial_client_id)
        });
        let client_secret = cx.new(|cx| {
            InputState::new(w, cx).masked(true).placeholder(
                if editing.is_some_and(|e| e["has_oauth_client_secret"] == true) {
                    "Leave blank to keep existing secret"
                } else {
                    "Client secret (optional, encrypted)"
                },
            )
        });
        let scopes = cx.new(|cx| {
            InputState::new(w, cx)
                .placeholder("Comma- or space-separated scopes")
                .default_value(initial_scopes)
        });

        self.hub.tools.prefs.integrations.copied_callback = false;
        self.hub.tools.prefs.integrations.setup = Some(SetupDraft {
            editing_id: editing.map(|v| string(v, "id")),
            revision: editing.map(|v| n(v, "revision")).unwrap_or(0),
            template,
            auth_kind,
            readonly,
            show_custom_oauth,
            space_ids,
            name,
            url,
            token,
            client_id,
            client_secret,
            scopes,
            error: None,
        });
        cx.notify();
    }

    fn submit_connector_setup(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(draft) = self.hub.tools.prefs.integrations.setup.clone() else {
            return;
        };
        let editing = draft.editing_id.is_some();
        let name = draft.name.read(cx).value().to_string();
        let url = draft.url.read(cx).value().to_string();
        let token = draft.token.read(cx).value().to_string();
        let client_id = draft.client_id.read(cx).value().to_string();
        let client_secret = draft.client_secret.read(cx).value().to_string();
        let scopes = draft.scopes.read(cx).value().to_string();

        let payload = match build_setup_payload(
            editing,
            draft.revision,
            &name,
            &url,
            draft.auth_kind,
            &token,
            &client_id,
            &client_secret,
            &scopes,
            &draft.space_ids,
        ) {
            Ok(v) => v,
            Err(err) => {
                if let Some(s) = &mut self.hub.tools.prefs.integrations.setup {
                    s.error = Some(err);
                }
                cx.notify();
                return;
            }
        };

        let (method, path) = if let Some(id) = &draft.editing_id {
            (Method::PATCH, format!("/api/v1/connectors/{id}"))
        } else {
            (Method::POST, "/api/v1/connectors".into())
        };
        let wants_oauth = !editing && draft.auth_kind == "oauth";
        let display_name = name.trim().to_owned();
        if let Some(s) = &mut self.hub.tools.prefs.integrations.setup {
            s.error = None;
        }
        self.request(
            method,
            path,
            Some(payload),
            w,
            cx,
            move |s, res, w, cx| match res {
                Ok(v) => {
                    s.hub.tools.prefs.integrations.setup = None;
                    s.hub.tools.prefs.integrations.copied_callback = false;
                    let created_id = field(&v["connector"], "id").to_owned();
                    if wants_oauth
                        && !created_id.is_empty()
                        && let Some(auth_url) = oauth::sign_in_url(&v, "connector", &created_id)
                    {
                        let host = auth_url.host_str().unwrap_or_default();
                        let sheet = Sheet::new(
                            format!("Sign in to {display_name}"),
                            format!("Sign in on {host}, then return here to refresh."),
                        )
                        .action("Open sign-in page", move |_, _, _, cx| {
                            cx.open_url(auth_url.as_str());
                            Ok(())
                        })
                        .action("Refresh connection", |s, _, w, cx| {
                            s.close_sheet(cx);
                            w.focus(&s.focus, cx);
                            s.refresh_hub(w, cx);
                            Ok(())
                        });
                        s.show_sheet(sheet, w, cx);
                    }
                    s.refresh_hub(w, cx);
                }
                Err(e) => {
                    if let Some(st) = &mut s.hub.tools.prefs.integrations.setup {
                        st.error = Some(e.into());
                    }
                    cx.notify();
                }
            },
        );
    }

    fn connector_setup_panel(&self, draft: &SetupDraft, cx: &Cx) -> Div {
        let data = self.hub.data("Connectors");
        let callback_url = {
            let raw = field(data, "oauth_callback_url");
            if raw.is_empty() {
                "Configure PUBLIC_URL on the server for callback URL".to_owned()
            } else {
                raw.to_owned()
            }
        };
        let has_callback = !field(data, "oauth_callback_url").is_empty();
        let editing = draft.editing_id.is_some();
        let tpl = draft.template.as_ref();
        let (glyph, tint) = tpl
            .map(|t| {
                let id = field(t, "id");
                connector_visual(if id.is_empty() {
                    field(t, "category")
                } else {
                    id
                })
            })
            .unwrap_or((Glyph::Plug, BLUE));
        let heading_text = if editing {
            format!("Edit connector  ·  {}", draft.name.read(cx).value())
        } else if let Some(t) = tpl {
            format!("Set up connector  ·  {}", field(t, "name"))
        } else {
            "Set up custom connector".into()
        };
        let mut card = pref_group()
            .border_color(rgb(BLUE).opacity(0.45))
            .p_5()
            .child(
                stack().gap_4().child(
                    row()
                        .gap_3()
                        .child(hig::tile(glyph, tint, 36.))
                        .child(
                            stack()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    row()
                                        .gap_2()
                                        .child(label(heading_text).text_size(px(15.)))
                                        .when(tpl.is_some(), |r| {
                                            r.child(hig::badge(
                                                "Official template",
                                                GREEN,
                                                Glyph::ShieldCheck,
                                            ))
                                        }),
                                )
                                .child(meta(if let Some(t) = tpl {
                                    format!("{}  ·  Server-side", field(t, "url"))
                                } else {
                                    "Remote HTTP  ·  Server-side".into()
                                })),
                        )
                        .child(
                            Button::new("close-connector-setup")
                                .ghost()
                                .small()
                                .icon(Glyph::X)
                                .accessibility_label("Close setup")
                                .tooltip("Close setup")
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.hub.tools.prefs.integrations.setup = None;
                                    s.hub.tools.prefs.integrations.copied_callback = false;
                                    cx.notify();
                                })),
                        ),
                ),
            );

        let mut fields = stack().gap_3();
        fields = fields.child(
            stack()
                .gap_1()
                .child(meta("Display name"))
                .child(Input::new(&draft.name).aria_label("Connector display name")),
        );

        if !editing {
            fields = fields.child(
                stack()
                    .gap_1()
                    .child(meta("Remote MCP URL"))
                    .child(Input::new(&draft.url).aria_label("Remote MCP URL")),
            );
            if let Some(t) = tpl
                && !field(t, "alt_readonly_url").is_empty()
            {
                let std_url = string(t, "url");
                let ro_url = string(t, "alt_readonly_url");
                let url_input = draft.url.clone();
                let is_ro = draft.readonly;
                fields = fields.child(
                    row().gap_2().child(
                        Button::new("toggle-linear-readonly")
                            .small()
                            .ghost()
                            .label(if is_ro {
                                "✓ Read-only endpoint (/mcp/readonly)"
                            } else {
                                "Use read-only endpoint (/mcp/readonly)"
                            })
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if let Some(st) = &mut s.hub.tools.prefs.integrations.setup {
                                    st.readonly = !st.readonly;
                                    let next = if st.readonly { &ro_url } else { &std_url };
                                    url_input.update(cx, |input, cx| {
                                        input.set_value(next.clone(), w, cx);
                                    });
                                    cx.notify();
                                }
                            })),
                    ),
                );
            }
            let mut segments = row().gap_1().p_1().rounded_md().bg(rgb(hig::SUNKEN));
            for (idx, (kind, title)) in [
                ("oauth", "OAuth 2.1"),
                ("token", "Bearer token"),
                ("none", "None"),
            ]
            .into_iter()
            .enumerate()
            {
                let active = draft.auth_kind == kind;
                segments = segments.child(tab(("setup-auth", idx), title, active).on_click(
                    cx.listener(move |s, _, _, cx| {
                        if let Some(st) = &mut s.hub.tools.prefs.integrations.setup {
                            st.auth_kind = kind;
                            st.error = None;
                            cx.notify();
                        }
                    }),
                ));
            }
            fields = fields.child(
                stack()
                    .gap_1()
                    .child(meta("Sign-in method"))
                    .child(segments),
            );
        }

        if draft.auth_kind == "token" {
            let hint = tpl.map(|t| field(t, "setup_hint")).unwrap_or_default();
            fields = fields.child(
                stack()
                    .gap_1()
                    .child(meta("API token (encrypted server-side)"))
                    .child(Input::new(&draft.token).aria_label("API token"))
                    .when(!hint.is_empty(), |s| {
                        s.child(pref_hint(hint.to_owned(), MUTED))
                    }),
            );
        } else if draft.auth_kind == "oauth" {
            let needs_client = tpl.is_some_and(|t| t["oauth_client_required"] == true);
            if !needs_client && !draft.show_custom_oauth {
                fields = fields.child(
                    pref_hint(
                        "Uses OAuth 2.1 with dynamic client registration (PKCE S256). No client ID required.",
                        GREEN,
                    ),
                ).child(
                    row().child(
                        Button::new("show-custom-oauth")
                            .small()
                            .ghost()
                            .label("Use custom OAuth client (optional)")
                            .on_click(cx.listener(|s, _, _, cx| {
                                if let Some(st) = &mut s.hub.tools.prefs.integrations.setup {
                                    st.show_custom_oauth = true;
                                    cx.notify();
                                }
                            })),
                    ),
                );
            } else {
                let hint = tpl.map(|t| field(t, "setup_hint")).unwrap_or_default();
                let copy_url = callback_url.clone();
                let copied = self.hub.tools.prefs.integrations.copied_callback;
                fields = fields
                    .when(!hint.is_empty(), |s| {
                        s.child(pref_hint(hint.to_owned(), BLUE))
                    })
                    .child(
                        row()
                            .flex_wrap()
                            .gap_3()
                            .child(
                                stack()
                                    .flex_1()
                                    .min_w(rems(12.))
                                    .gap_1()
                                    .child(meta("OAuth Client ID"))
                                    .child(
                                        Input::new(&draft.client_id).aria_label("OAuth Client ID"),
                                    ),
                            )
                            .child(
                                stack()
                                    .flex_1()
                                    .min_w(rems(12.))
                                    .gap_1()
                                    .child(meta("Client secret (encrypted)"))
                                    .child(
                                        Input::new(&draft.client_secret)
                                            .aria_label("OAuth Client secret"),
                                    ),
                            ),
                    )
                    .child(
                        stack()
                            .gap_1()
                            .child(meta("Callback URL (add to your OAuth app's redirect URIs)"))
                            .child(
                                row()
                                    .gap_2()
                                    .px_3()
                                    .py_2()
                                    .rounded_md()
                                    .bg(rgb(hig::SUNKEN))
                                    .border_1()
                                    .border_color(rgb(BORDER))
                                    .child(
                                        meta(callback_url).flex_1().min_w_0().text_color(rgb(TEXT)),
                                    )
                                    .when(has_callback, |r| {
                                        r.child(
                                            Button::new("copy-connector-callback")
                                                .small()
                                                .label(if copied { "Copied" } else { "Copy" })
                                                .on_click(cx.listener(move |s, _, _, cx| {
                                                    cx.write_to_clipboard(
                                                        gpui::ClipboardItem::new_string(
                                                            copy_url.clone(),
                                                        ),
                                                    );
                                                    s.hub
                                                        .tools
                                                        .prefs
                                                        .integrations
                                                        .copied_callback = true;
                                                    cx.notify();
                                                })),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        stack()
                            .gap_1()
                            .child(meta("Scopes (optional, prefilled from template)"))
                            .child(Input::new(&draft.scopes).aria_label("OAuth scopes")),
                    );
            }
        }

        let spaces = self.hub.rows("Settings spaces", "spaces");
        let mut space_pills = row().flex_wrap().gap_2().child(
            tab("setup-space-all", "All Spaces", draft.space_ids.is_empty()).on_click(cx.listener(
                |s, _, _, cx| {
                    if let Some(st) = &mut s.hub.tools.prefs.integrations.setup {
                        st.space_ids.clear();
                        cx.notify();
                    }
                },
            )),
        );
        for (idx, sp) in spaces.iter().enumerate() {
            let sid = string(sp, "id");
            let sname = string(sp, "name");
            if sid.is_empty() || sname.is_empty() {
                continue;
            }
            let selected = draft.space_ids.contains(&sid);
            space_pills = space_pills.child(tab(("setup-space", idx), sname, selected).on_click(
                cx.listener(move |s, _, _, cx| {
                    if let Some(st) = &mut s.hub.tools.prefs.integrations.setup {
                        if st.space_ids.contains(&sid) {
                            st.space_ids.retain(|x| x != &sid);
                        } else {
                            st.space_ids.push(sid.clone());
                        }
                        cx.notify();
                    }
                }),
            ));
        }
        fields = fields.child(stack().gap_1().child(meta("Spaces")).child(space_pills));

        if let Some(err) = &draft.error {
            fields = fields.child(pref_hint(err.clone(), RED));
        }

        let docs_url = tpl.and_then(|t| safe_https_url(field(t, "docs_url")));
        let save_label = if editing {
            "Save changes"
        } else if draft.auth_kind == "oauth" {
            "Save & Sign in…"
        } else {
            "Save & Connect"
        };
        let footer = row()
            .flex_wrap()
            .gap_2()
            .when_some(docs_url, |r, url| {
                r.child(
                    Button::new("setup-docs-link")
                        .small()
                        .ghost()
                        .label("Setup guide ↗")
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                )
            })
            .child(div().flex_1())
            .child(pref_button(link(
                "cancel-connector-setup",
                "Cancel",
                cx,
                |s, _, _| {
                    s.hub.tools.prefs.integrations.setup = None;
                    s.hub.tools.prefs.integrations.copied_callback = false;
                },
            )))
            .child(
                Button::new("submit-connector-setup")
                    .small()
                    .primary()
                    .label(save_label)
                    .on_click(cx.listener(|s, _, w, cx| s.submit_connector_setup(w, cx))),
            );

        card = card.child(fields.pt_3()).child(rule()).child(footer.pt_3());
        card
    }

    pub(super) fn integrations_settings(&self, cx: &Cx) -> Div {
        let data = self.hub.data("Connectors");
        let connectors = self.hub.rows("Connectors", "connectors");
        let presets = array(data, "presets");
        let spaces = self.hub.rows("Settings spaces", "spaces");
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
                    "+ Custom connector…",
                    cx,
                    |s, w, cx| s.open_connector_setup(None, None, w, cx),
                ))),
        );

        if let Some(draft) = &self.hub.tools.prefs.integrations.setup {
            d = d.child(self.connector_setup_panel(draft, cx));
        }

        if !local {
            let active = connectors
                .iter()
                .filter(|v| v["kind"] != "desktop_stdio" && v["status"] == "connected")
                .count();
            d = d.child(
                pref_group().child(
                    pref_row()
                        .min_h(px(48.))
                        .child(pref_status(format!("{active} active"), GREEN))
                        .child(meta(
                            "All remote MCPs run server-side (always available to background tasks)",
                        )),
                ),
            );
        }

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
            let matched_preset = find_preset_for_connector(presets, v);
            let (glyph, tint) = matched_preset
                .map(|p| connector_visual(field(p, "id")))
                .unwrap_or_else(|| {
                    if v["kind"] == "desktop_stdio" {
                        (Glyph::HardDrive, MUTED)
                    } else {
                        (Glyph::Plug, BLUE)
                    }
                });
            let kind = match field(v, "kind") {
                "desktop_stdio" => "Local process",
                "server_stdio" => "Server process",
                _ => "Remote HTTP",
            };
            let space_label = space_summary(spaces, &lines(v, "space_ids"));
            let hint = if v["kind"] == "desktop_stdio" {
                format!(
                    "{kind}  ·  {space_label}  ·  {} tools",
                    array(v, "tools").len()
                )
            } else {
                format!(
                    "{kind}  ·  {}  ·  Server-side  ·  {space_label}  ·  {} tools",
                    auth_label(field(v, "auth_kind")),
                    array(v, "tools").len()
                )
            };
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
            let edit_tpl = matched_preset.cloned();
            let restart_path = format!("{path}/restart");
            let stop_path = format!("{path}/stop");
            let logs_path = format!("/api/v1/{path}/logs");
            let logs_title = format!("{name} · logs");
            let more = more(("connector", i), name).dropdown_menu(move |menu, _, _| {
                let (o_edit, o_restart, o_stop, o_logs) =
                    (owner.clone(), owner.clone(), owner.clone(), owner.clone());
                let (old, edit_tpl, restart_path, stop_path, logs_path, logs_title) = (
                    old.clone(),
                    edit_tpl.clone(),
                    restart_path.clone(),
                    stop_path.clone(),
                    logs_path.clone(),
                    logs_title.clone(),
                );
                menu.item(PopupMenuItem::new("Edit…").on_click(move |_, w, cx| {
                    let _ = o_edit.update(cx, |s, cx| {
                        s.open_connector_setup(edit_tpl.clone(), Some(old.clone()), w, cx)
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
                        row()
                            .gap_3()
                            .flex_1()
                            .min_w(rems(10.))
                            .id(("policies", i))
                            .cursor_pointer()
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.hub.tools.prefs.expanded_connector = Some(target.clone());
                                cx.notify()
                            }))
                            .child(hig::tile(glyph, tint, 36.))
                            .child(setting(name, hint)),
                    )
                    .child(state.w(rems(11.)))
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
                "No connected connectors yet. Pick one from the catalog below or add a custom connector."
            }))));
        }
        if !local && !presets.is_empty() {
            d = d.child(self.connector_catalog(presets, connectors, cx));
        }
        d.child(pref_hint(
            "Ask requires approval before each call. Off prevents that tool from running.",
            MUTED,
        ))
    }

    fn connector_catalog(&self, presets: &[Value], connectors: &[Value], cx: &Cx) -> Div {
        let filter = self.hub.tools.prefs.integrations.catalog_filter;
        let query = self.hub.tools.prefs.search.read(cx).value().to_lowercase();
        let oauth_count = presets.iter().filter(|p| catalog_group(p) == 1).count();
        let token_count = presets.iter().filter(|p| catalog_group(p) == 2).count();
        let app_count = presets.iter().filter(|p| catalog_group(p) == 3).count();

        let header = row()
            .flex_wrap()
            .gap_2()
            .child(section_title("Official connector catalog"))
            .child(hig::badge(
                format!("{} templates", presets.len()),
                BLUE,
                Glyph::Sparkles,
            ))
            .child(div().flex_1())
            .child(meta(
                "Suggested background tasks pair straight onto each connector",
            ));

        let mut chips = row().flex_wrap().gap_2();
        for (idx, title) in [
            (0usize, format!("All   {}", presets.len())),
            (1, format!("OAuth ready   {oauth_count}")),
            (2, format!("Token   {token_count}")),
            (3, format!("App ID   {app_count}")),
        ] {
            let active = filter == idx;
            chips = chips.child(
                tab(("catalog-filter", idx), title, active).on_click(cx.listener(
                    move |s, _, _, cx| {
                        s.hub.tools.prefs.integrations.catalog_filter = idx;
                        cx.notify();
                    },
                )),
            );
        }

        let mut grid = div().flex().flex_wrap().gap_3().w_full();
        let mut shown = 0usize;
        for (i, preset) in presets.iter().enumerate() {
            let name = field(preset, "name");
            let desc = field(preset, "description");
            let cat = field(preset, "category");
            if filter != 0 && catalog_group(preset) != filter {
                continue;
            }
            if !query.is_empty()
                && !format!("{name} {desc} {cat}")
                    .to_lowercase()
                    .contains(&query)
            {
                continue;
            }
            shown += 1;
            let (glyph, tint) = connector_visual(field(preset, "id"));
            let (badge_text, badge_color) = auth_mode_badge(preset);
            let url = field(preset, "url");
            let alt_ro = field(preset, "alt_readonly_url");
            let connected = connectors.iter().find(|c| {
                let cu = normalize_url(field(c, "url"));
                cu == normalize_url(url) || (!alt_ro.is_empty() && cu == normalize_url(alt_ro))
            });
            let action_btn = if let Some(existing) = connected {
                let cid = string(existing, "id");
                pref_button(
                    Button::new(("catalog-manage", i))
                        .small()
                        .label("Manage")
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.hub.tools.prefs.expanded_connector = Some(cid.clone());
                            cx.notify();
                        })),
                )
            } else {
                let tpl = preset.clone();
                let is_dcr = catalog_group(preset) == 1;
                let btn = Button::new(("catalog-connect", i))
                    .small()
                    .label(if is_dcr { "Connect" } else { "Set up…" })
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.open_connector_setup(Some(tpl.clone()), None, w, cx);
                    }));
                if is_dcr {
                    btn.primary()
                } else {
                    pref_button(btn)
                }
            };
            let wisp = preset.get("suggested_task").filter(|w| w.is_object());
            let wisp_row = wisp.map(|w| {
                let wisp_title = string(w, "title");
                let wisp_prompt = string(w, "prompt");
                let is_connected = connected.is_some();
                row()
                    .gap_2()
                    .pt_2()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .child(hig::icon(Glyph::Sparkles, BLUE, 13.))
                    .child(meta(format!("Task: {wisp_title}")).flex_1().min_w_0())
                    .when(is_connected && !wisp_prompt.is_empty(), |r| {
                        r.child(
                            Button::new(("catalog-wisp", i))
                                .small()
                                .ghost()
                                .label("Draft")
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.new_wisp_with_prompt(wisp_prompt.clone(), w, cx);
                                })),
                        )
                    })
            });

            grid = grid.child(
                panel().flex_1().min_w(px(280.)).p_4().child(
                    stack()
                        .gap_2()
                        .child(
                            row()
                                .gap_3()
                                .child(hig::tile(glyph, tint, 34.))
                                .child(
                                    stack()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.))
                                        .child(
                                            row()
                                                .flex_wrap()
                                                .gap_2()
                                                .child(label(name.to_owned()).text_size(px(14.)))
                                                .child(hig::badge(
                                                    badge_text,
                                                    badge_color,
                                                    if badge_color == GREEN {
                                                        Glyph::ShieldCheck
                                                    } else {
                                                        Glyph::KeyRound
                                                    },
                                                )),
                                        )
                                        .child(meta(strip_scheme(url).to_owned()).truncate()),
                                )
                                .when(connected.is_some(), |r| {
                                    r.child(pref_status("Connected", GREEN))
                                })
                                .child(action_btn),
                        )
                        .child(meta(desc.to_owned()).text_color(rgb(TEXT)))
                        .children(wisp_row),
                ),
            );
        }
        if shown == 0 {
            grid = grid.child(pref_group().child(pref_row().child(meta(
                "No matching catalog templates. Try another filter or clear search.",
            ))));
        }

        let gdrive = presets
            .iter()
            .find(|p| field(p, "id") == "google-drive")
            .cloned();
        let footer = row()
            .flex_wrap()
            .gap_2()
            .child(
                pref_hint(
                    "Tier 2 (Google Workspace, Microsoft 365) requires vendor OAuth app registration — configure manually via + Custom connector….",
                    MUTED,
                )
                .flex_1(),
            )
            .when_some(gdrive, |r, tpl| {
                r.child(
                    Button::new("open-google-drive-preset")
                        .small()
                        .ghost()
                        .label("Google Drive preset →")
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.open_connector_setup(Some(tpl.clone()), None, w, cx);
                        })),
                )
            });

        stack()
            .gap_3()
            .pt_2()
            .child(header)
            .child(chips)
            .child(grid)
            .child(footer)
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
            let mode = match tool["write"].as_bool() {
                Some(false) => " (read)",
                Some(true) => " (write)",
                None => "",
            };
            let title = if description.is_empty() {
                format!("{name}{mode}")
            } else {
                format!("{description}{mode}")
            };
            let mut segments = row().gap_1().p_1().rounded_md().bg(rgb(hig::SUNKEN));
            for (key, label_text) in [("allow", "Allow"), ("ask", "Ask"), ("off", "Off")] {
                let (name, path, connector) = (
                    name.to_owned(),
                    format!("connectors/{id}"),
                    string(v, "name"),
                );
                let active = tool["policy"] == key;
                segments = segments.child(
                    tab(
                        (SharedString::from(format!("{id}-{key}")), i),
                        label_text,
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
                    .child(div().flex_1().min_w(rems(10.)).child(title))
                    .child(segments),
            );
        }
        if tools.is_empty() {
            body = body.child(meta("No tools discovered. Test the connection to refresh."))
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_lookup_matches_readonly_variant_and_ignores_trailing_slash() {
        let presets = vec![json!({
            "id": "linear",
            "url": "https://mcp.linear.app/mcp",
            "alt_readonly_url": "https://mcp.linear.app/mcp/readonly",
            "auth_kind": "oauth",
            "auth_mode": "dcr"
        })];
        let conn = json!({"url": "https://MCP.LINEAR.APP/mcp/readonly/"});
        assert_eq!(
            find_preset_for_connector(&presets, &conn).map(|p| field(p, "id")),
            Some("linear")
        );
        assert_eq!(catalog_group(&presets[0]), 1);
        assert_eq!(auth_mode_badge(&presets[0]).0, "OAuth 2.1");
    }

    #[test]
    fn build_setup_payload_validates_oauth_and_token_rules() {
        assert!(
            build_setup_payload(
                false,
                0,
                "",
                "https://mcp.example.com",
                "oauth",
                "",
                "",
                "",
                "",
                &[]
            )
            .is_err()
        );
        assert!(
            build_setup_payload(
                false,
                0,
                "CF",
                "https://mcp.cloudflare.com/mcp",
                "token",
                "",
                "",
                "",
                "",
                &[]
            )
            .is_err()
        );
        assert!(
            build_setup_payload(
                false,
                0,
                "Drive",
                "https://drivemcp.googleapis.com/mcp/v1",
                "oauth",
                "",
                "",
                "secret",
                "",
                &[]
            )
            .is_err()
        );

        let created = build_setup_payload(
            false,
            0,
            "Linear",
            "https://mcp.linear.app/mcp/readonly",
            "oauth",
            "",
            "",
            "",
            "",
            &["sp-1".into()],
        )
        .unwrap();
        assert_eq!(created["auth_kind"], "oauth");
        assert_eq!(created["kind"], "remote_http");
        assert_eq!(created["space_ids"], json!(["sp-1"]));

        let edited = build_setup_payload(
            true,
            3,
            "GitHub",
            "https://api.githubcopilot.com/mcp/",
            "token",
            "",
            "",
            "",
            "",
            &[],
        )
        .unwrap();
        assert_eq!(edited["revision"], 3);
        assert!(edited.get("token").is_none());
        assert!(edited.get("url").is_none());
    }
}
