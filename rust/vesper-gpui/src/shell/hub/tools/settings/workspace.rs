use super::*;
use vesper_client_shell::settings::settings_helpers::*;

impl Workspace {
    pub(super) fn workspace_settings(&self, cx: &Cx) -> Div {
        let runner = self.hub.data("Runner");
        let d = pref_body().gap(px(16.)).child(self.pref_tabs(
            &[
                "Setup & limits",
                "Media providers",
                "Web search",
                "Features",
            ],
            cx,
        ));
        match self.pref_tab() {
            1 => return d.child(self.media_defaults(cx)),
            2 => return d.child(self.web_search_card(cx)),
            3 => return d.child(self.optional_features(cx)),
            _ => {}
        }
        let d = d.child(self.setup_checklist(cx));
        if !runner.is_object() {
            return d.child(meta(if self.hub.pending.contains_key("Runner") {
                "Loading workspace settings…"
            } else {
                "Workspace limits unavailable. Refresh to retry."
            }));
        }
        let routing = runner["subagent_tier_routing"] != false;
        let limit = n(runner, "max_concurrent_subagents");
        let choices = (1..=16)
            .map(|i| (i.to_string(), format!("{i} per turn")))
            .collect();
        let limits = pref_group()
            .child(self.compaction_card(runner, cx))
            .child(rule())
            .child(
                pref_row()
                    .min_h(px(70.))
                    .child(setting(
                        "Concurrent subagents",
                        "Maximum helpers and explorers per active turn.",
                    ))
                    .child(models::picker(
                        "concurrency".into(),
                        "Concurrent subagents".into(),
                        &limit.to_string(),
                        choices,
                        self.saving_setting("Runner"),
                        cx,
                        |s, value, w, cx| {
                            if let Ok(n) = number(&value, 1, 16) {
                                s.hub_write(
                                    Method::PUT,
                                    "runner/settings".into(),
                                    Some(json!({"max_concurrent_subagents":n})),
                                    w,
                                    cx,
                                )
                            }
                        },
                    )),
            );
        d.child(
            stack()
                .gap_3()
                .child(pref_header("Chat limits"))
                .child(limits),
        )
        .child(
            row()
                .flex_wrap()
                .child(hig::icon(Glyph::GitBranch, BLUE, 15.))
                .child(
                    meta(if routing {
                        "Automatic model routing is on."
                    } else {
                        "Automatic model routing is off."
                    })
                    .text_color(rgb(BLUE))
                    .flex_1(),
                )
                .child(
                    link("go-tiers", "Configure in Runners ›", cx, |s, w, cx| {
                        s.settings_page("runners", w, cx);
                        s.set_pref_tab(0, cx)
                    })
                    .text_color(rgb(BLUE)),
                ),
        )
    }

    /// The optional features, each with its switch, in the server's order.
    fn optional_features(&self, cx: &Cx) -> Div {
        let data = self.hub.data("Features");
        let mut list = pref_group();
        for (i, f) in array(data, "features").iter().enumerate() {
            let key = string(f, "key");
            if key.is_empty() || !key.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
                continue;
            }
            let name = string(f, "name");
            let on = f["enabled"] == true;
            let selector = format!("feature-switch-{key}");
            list = list.when(i > 0, |g| g.child(rule())).child(
                pref_row()
                    .min_h(px(64.))
                    .child(setting(&name, field(f, "description").to_owned()))
                    .child(
                        pref_switch(("feature", i), &name, on)
                            .tooltip(if on { "Turn off" } else { "Turn on" })
                            .disabled(self.saving_setting("Features"))
                            .debug_selector(move || selector.clone())
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.hub_write(
                                    Method::PUT,
                                    format!("features/{key}"),
                                    Some(json!({ "enabled": !on })),
                                    w,
                                    cx,
                                )
                            })),
                    ),
            );
        }
        let header = stack()
            .gap_1()
            .child(pref_header("Optional features"))
            .child(meta(
                "A feature that’s off leaves the sidebar, menus and your personas’ tools. \
             Its data stays, and anything it already runs keeps running.",
            ));
        if !data["features"].is_array() {
            return header.child(meta(if self.hub.pending.contains_key("Features") {
                "Loading features…"
            } else {
                "Features unavailable. Refresh to retry."
            }));
        }
        stack().gap_3().child(header).child(list)
    }

    fn web_search_card(&self, cx: &Cx) -> Div {
        card()
            .child(
                row()
                    .child(setting(
                        "Web search",
                        "Cloud harnesses use their built-in search by default. Add BRAVE_SEARCH_API_KEY, TAVILY_API_KEY, or VESPER_WEB_SEARCH_URL in Secrets to enable Vesper’s shared web_search across every harness (including local models).",
                    ))
                    .child(link("go-web-search-secrets", "Manage secrets", cx, |s, w, cx| {
                        s.hub_open("/settings/secrets", w, cx)
                    })),
            )
    }

    pub(super) fn compaction_card(&self, v: &Value, cx: &Cx) -> Div {
        let current = v["default_auto_rollover_tokens"].as_i64();
        let effective = n(v, "effective_default_auto_rollover_tokens");
        let busy = self.saving_setting("Runner");
        let mut options = vec![("default".to_owned(), "Server default".to_owned())];
        for (label, n) in [
            ("50k", 50000),
            ("100k", 100000),
            ("250k", 250000),
            ("500k", 500000),
            ("1M", 1000000),
            ("Off", 0),
        ] {
            options.push((n.to_string(), label.into()))
        }
        options.push(("custom".into(), "Custom…".into()));
        let selected = current.map_or("default".to_owned(), |i| i.to_string());
        let hint = if effective > 0 {
            format!(
                "{}Compact after {} tokens unless a chat overrides it.",
                if current.is_none() {
                    "Server default · "
                } else {
                    ""
                },
                vesper_client_chat::chat::context_meter::cc_chat_context_format_tokens(effective)
            )
        } else {
            "Off unless a chat sets its own threshold.".into()
        };
        pref_row()
            .min_h(px(70.))
            .child(setting("Automatic compaction", hint))
            .child(models::picker(
                "compaction".into(),
                "Automatic compaction".into(),
                &selected,
                options,
                busy,
                cx,
                move |s, value, w, cx| match value.as_str() {
                    "custom" => s.form(
                        "Custom auto-compaction threshold",
                        "Save",
                        vec![item("Tokens", effective.to_string())],
                        w,
                        cx,
                        |s, values, w, cx| {
                            s.save_threshold(
                                Some(number(&values["Tokens"], 1, 10_000_000)?),
                                w,
                                cx,
                            );
                            Ok(())
                        },
                    ),
                    "default" => s.save_threshold(None, w, cx),
                    _ => {
                        if let Ok(v) = value.parse() {
                            s.save_threshold(Some(v), w, cx)
                        }
                    }
                },
            ))
    }

    fn save_threshold(&mut self, value: Option<i64>, w: &mut Window, cx: &mut Cx) {
        self.hub_write(
            Method::PUT,
            "runner/settings".into(),
            Some(json!({"default_auto_rollover_tokens":value})),
            w,
            cx,
        )
    }

    fn setup_checklist(&self, cx: &Cx) -> Div {
        let mut panel = pref_group();
        let keys = ["Runner", "Models", "Credentials", "Setup spaces"];
        if keys.iter().any(|k| self.hub.data(k).is_null()) {
            return panel.child(muted(
                if keys.iter().any(|k| self.hub.pending.contains_key(k)) {
                    "Checking workspace…"
                } else {
                    "Setup status unavailable. Refresh to retry."
                },
            ));
        }
        let v = self.hub.data("Runner");
        let spaces = self.hub.rows("Setup spaces", "spaces");
        let connected: Vec<_> = spaces
            .iter()
            .filter(|s| n(s, "repo_count") > 0 || !array(s, "repositories").is_empty())
            .collect();
        let credentials = self.hub.data("Credentials");
        let checklist = sh_set_setup_checklist(
            connected.len() as i64,
            connected
                .first()
                .copied()
                .or_else(|| spaces.first())
                .map(|s| string(s, "id")),
            array(credentials, "secrets")
                .iter()
                .any(|item| field(item, "name").starts_with("harness:")),
            self.hub
                .data("Models")
                .as_array()
                .into_iter()
                .flatten()
                .map(|g| ShSetHarnessModelHealthInput {
                    label: string(g, "label"),
                    available: g["available"] == true,
                    checking: g["checking"] == true,
                    unavailable_reason: g["unavailable_reason"].as_str().map(str::to_owned),
                })
                .collect(),
            v["online"] == true,
            v["starting"] == true,
            online_runner_slots(v),
        );
        let ready = checklist.iter().filter(|s| s.done).count();
        let total = checklist.len();
        for (i, step) in checklist.into_iter().enumerate() {
            panel = panel.when(i > 0, |p| p.child(rule())).child(
                pref_row()
                    .min_h(px(60.))
                    .py(px(7.))
                    .child(hig::icon(
                        if step.done {
                            Glyph::CircleCheck
                        } else {
                            Glyph::Clock
                        },
                        if step.done { GREEN } else { GOLD },
                        18.,
                    ))
                    .child(setting(&step.label, step.detail))
                    .child(
                        link(
                            ("setup", i),
                            format!("{} ›", step.link_label),
                            cx,
                            move |s, w, cx| {
                                if step.id == "repo"
                                    && let Some(id) = step
                                        .href
                                        .strip_prefix("/spaces/")
                                        .filter(|id| valid(id) && *id != "new")
                                {
                                    s.space_repositories(id.into(), w, cx)
                                } else {
                                    s.hub_open(&step.href, w, cx)
                                }
                            },
                        )
                        .text_color(rgb(BLUE)),
                    ),
            );
        }
        stack()
            .gap_4()
            .child(pref_header("Workspace setup").child(meta(format!("{ready} of {total} ready"))))
            .child(hig::meter(ready as f32 / total.max(1) as f32, BLUE))
            .child(panel)
    }

    fn media_defaults(&self, cx: &Cx) -> Div {
        let mut d = card().child(label("Media providers"));
        let img = self.hub.data("Image engine");
        if img.is_object() {
            let options = sh_set_image_engine_choices(
                array(img, "options")
                    .iter()
                    .map(|o| ShSetImageEngineOptionInput {
                        engine: string(o, "engine"),
                        label: string(o, "label"),
                        available: o["available"] == true,
                        model: o["model"].as_str().map(str::to_owned),
                        reason: o["reason"].as_str().map(str::to_owned),
                    })
                    .collect(),
            );
            let selected = field(img, "engine");
            let mut engines = row().flex_wrap();
            let mut hint = String::new();
            for (i, opt) in options.into_iter().enumerate() {
                let active = selected == opt.value;
                if active {
                    hint = opt.detail.clone()
                }
                engines = engines.child(
                    tab(("image", i), opt.label, active)
                        .tooltip(opt.detail)
                        .disabled(self.saving_setting("Image engine"))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if !active {
                                s.hub_write(
                                    Method::PUT,
                                    "image-engine".into(),
                                    Some(json!({"engine":opt.value})),
                                    w,
                                    cx,
                                )
                            }
                        })),
                );
            }
            d = d
                .child(muted("Image model"))
                .child(engines)
                .child(muted(hint));
        }
        let media = self.hub.data("Media providers");
        for (cap, title) in [
            ("music", "Music"),
            ("video", "Video"),
            ("tts", "Persona voices"),
            ("script", "Scripts"),
        ] {
            let providers: Vec<_> = array(media, "providers")
                .iter()
                .filter(|v| array(v, "capabilities").iter().any(|c| c == cap))
                .collect();
            if providers.is_empty() {
                continue;
            }
            let selected = field(&media["defaults"], cap);
            let mut options = row().flex_wrap().child(label(title).flex_1());
            for (id, name, enabled, hint) in
                std::iter::once(("", "Auto", true, "Clear the workspace override")).chain(
                    providers.iter().map(|v| {
                        (
                            field(v, "id"),
                            field(v, "label"),
                            v["enabled"] == true
                                && v["available"] == true
                                && v["coming_soon"] != true,
                            v["unavailable_reason"]
                                .as_str()
                                .unwrap_or(field(v, "description")),
                        )
                    }),
                )
            {
                let active = id == selected;
                let key = SharedString::from(format!("media-{cap}-{id}"));
                let id = id.to_owned();
                options = options.child(
                    tab(key, name.to_owned(), active)
                        .tooltip(hint.to_owned())
                        .disabled(!enabled || self.saving_setting("Media providers"))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if !active {
                                s.hub_write(
                                    Method::PUT,
                                    format!("media/defaults/{cap}"),
                                    Some(json!({"provider_id":id})),
                                    w,
                                    cx,
                                )
                            }
                        })),
                );
            }
            d = d.child(options);
        }
        if img.is_null() || media.is_null() {
            d = d.child(muted(
                if self.hub.pending.contains_key("Media providers")
                    || self.hub.pending.contains_key("Image engine")
                {
                    "Loading media providers…"
                } else {
                    "Some media settings are unavailable. Refresh to retry."
                },
            ));
        }
        let mut section = stack().gap_5().child(d);
        let providers = array(media, "providers");
        if !providers.is_empty() {
            let mut list = pref_group();
            for (i, p) in providers.iter().enumerate() {
                let id = string(p, "id");
                if !valid(&id) {
                    continue;
                }
                let name = string(p, "label");
                let desc = field(p, "description");
                let coming_soon = p["coming_soon"] == true;
                let available = p["available"] == true;
                let enabled = p["enabled"] == true;
                let caps = lines(p, "capabilities").join(" · ");
                let hint = if !desc.is_empty() && !caps.is_empty() {
                    format!("{desc} · {caps}")
                } else if !desc.is_empty() {
                    desc.to_owned()
                } else {
                    caps
                };
                let (state_text, state_color) = if coming_soon {
                    ("Coming soon", MUTED)
                } else if !enabled {
                    ("Disabled", MUTED)
                } else if available {
                    ("Available", GREEN)
                } else {
                    ("Needs setup", GOLD)
                };

                let mut actions = row().flex_wrap().gap_2();
                if !coming_soon {
                    let check_path = format!("media/providers/{id}/check");
                    let check_name = name.clone();
                    actions = actions.child(
                        pref_button(link(
                            ("media-check", i),
                            "Test connection",
                            cx,
                            move |s, w, cx| {
                                let label_name = check_name.clone();
                                s.request(
                                    Method::POST,
                                    format!("/api/v1/{check_path}"),
                                    None,
                                    w,
                                    cx,
                                    move |s, res, _, _| match res {
                                        Ok(v) if v["ok"] == true => {
                                            let msg = field(&v, "message");
                                            s.hub.notice = Some(if msg.is_empty() {
                                                format!("{label_name} connection verified.")
                                            } else {
                                                msg.to_owned()
                                            });
                                        }
                                        Ok(v) => {
                                            let msg = field(&v, "message");
                                            s.hub.notice = Some(if msg.is_empty() {
                                                format!("{label_name} connection check failed.")
                                            } else {
                                                msg.to_owned()
                                            });
                                        }
                                        Err(e) => s.hub.notice = Some(e.into()),
                                    },
                                );
                            },
                        ))
                        .disabled(!available || self.saving_setting("Media providers"))
                        .debug_selector({
                            let id = id.clone();
                            move || format!("media-provider-check-{id}")
                        }),
                    );

                    let provider_val = p.clone();
                    let cfg_id = id.clone();
                    let cfg_name = name.clone();
                    actions = actions.child(
                        pref_button(link(
                            ("media-config", i),
                            "Configure…",
                            cx,
                            move |s, w, cx| {
                                let pv = provider_val.clone();
                                let pid = cfg_id.clone();
                                let fields_spec = array(&pv, "fields").to_vec();
                                let secret_key = fields_spec
                                    .iter()
                                    .find(|f| field(f, "kind") == "secret")
                                    .map(|f| string(f, "key"));
                                let mut initial_settings =
                                    pv["settings"].as_object().cloned().unwrap_or_default();
                                for f in &fields_spec {
                                    let fkey = field(f, "key");
                                    if !fkey.is_empty()
                                        && field(f, "kind") != "secret"
                                        && !initial_settings.contains_key(fkey)
                                    {
                                        initial_settings
                                            .insert(fkey.to_owned(), json!(field(f, "default")));
                                    }
                                }
                                let settings_json =
                                    serde_json::to_string_pretty(&Value::Object(initial_settings))
                                        .unwrap_or_else(|_| "{}".into());
                                let mut form_fields = vec![
                                    item(
                                        "Enabled · yes or no",
                                        if pv["enabled"] == true { "yes" } else { "no" },
                                    ),
                                    area("Settings JSON", settings_json),
                                ];
                                if secret_key.is_some() {
                                    form_fields.push(Field(
                                        "API key / secret · leave blank to keep",
                                        String::new(),
                                        0,
                                    ));
                                }
                                s.form(
                                    format!("Configure {cfg_name}"),
                                    "Save",
                                    form_fields,
                                    w,
                                    cx,
                                    move |s, vals, w, cx| {
                                        let en = match vals["Enabled · yes or no"]
                                            .trim()
                                            .to_lowercase()
                                            .as_str()
                                        {
                                            "yes" => true,
                                            "no" => false,
                                            _ => return Err("Enter yes or no.".into()),
                                        };
                                        let parsed: Value = serde_json::from_str(
                                            &vals["Settings JSON"],
                                        )
                                        .map_err(|_| {
                                            "Enter valid JSON for provider settings.".to_owned()
                                        })?;
                                        let Some(settings_obj) = parsed.as_object() else {
                                            return Err(
                                                "Provider settings must be a JSON object.".into()
                                            );
                                        };
                                        let mut secrets = serde_json::Map::new();
                                        if let Some(skey) = &secret_key
                                            && let Some(val) =
                                                vals.get("API key / secret · leave blank to keep")
                                            && !val.trim().is_empty()
                                        {
                                            secrets.insert(skey.clone(), json!(val.trim()));
                                        }
                                        s.hub_write(
                                            Method::PUT,
                                            format!("media/providers/{pid}"),
                                            Some(json!({
                                                "enabled": en,
                                                "settings": settings_obj,
                                                "secrets": secrets,
                                            })),
                                            w,
                                            cx,
                                        );
                                        Ok(())
                                    },
                                );
                            },
                        ))
                        .debug_selector({
                            let id = id.clone();
                            move || format!("media-provider-configure-{id}")
                        }),
                    );

                    if let Some(secrets_set) = p["secrets_set"].as_object() {
                        for (skey, set) in secrets_set {
                            if set == &json!(true) {
                                let clear_path =
                                    format!("media/providers/{id}/secret?field={skey}");
                                let clear_name = name.clone();
                                let clear_key = skey.clone();
                                actions = actions.child(
                                    link(
                                        (SharedString::from(format!("media-clear-{id}-{skey}")), i),
                                        "Clear key…",
                                        cx,
                                        move |s, _, cx| {
                                            s.ask(
                                                format!(
                                                    "Remove saved {clear_key} for {clear_name}?"
                                                ),
                                                Method::DELETE,
                                                clear_path.clone(),
                                                None,
                                                cx,
                                            )
                                        },
                                    )
                                    .text_color(rgb(RED)),
                                );
                            }
                        }
                    }
                }

                list = list.when(i > 0, |g| g.child(rule())).child(
                    pref_row()
                        .min_h(px(68.))
                        .child(setting(&name, hint))
                        .child(pref_status(state_text, state_color))
                        .child(actions),
                );
            }
            section = section.child(
                stack()
                    .gap_3()
                    .child(pref_header("Provider configuration"))
                    .child(list),
            );
        }
        section
    }
}

fn online_runner_slots(v: &Value) -> Vec<ShSetRunnerSlotInput> {
    array(v, "runners")
        .iter()
        .filter(|r| r["online"] != false)
        .map(|r| ShSetRunnerSlotInput {
            backend: string(r, "backend"),
            max_concurrent: r["slot_limit"]
                .as_i64()
                .unwrap_or(i64::MAX)
                .min(n(r, "max_concurrent")),
        })
        .collect()
}

#[cfg(test)]
#[test]
fn setup_checklist_excludes_offline_runners() {
    let v = json!({
        "runners": [
            {"id": "live-1", "backend": "microvm", "max_concurrent": 4, "online": true},
            {"id": "live-legacy", "backend": "fake", "max_concurrent": 2, "slot_limit": 1},
            {"id": "down-1", "backend": "host", "max_concurrent": 8, "online": false}
        ]
    });
    let slots = online_runner_slots(&v);
    assert_eq!(slots.len(), 2);
    assert_eq!(slots[0].backend, "microvm");
    assert_eq!(slots[0].max_concurrent, 4);
    assert_eq!(slots[1].backend, "fake");
    assert_eq!(slots[1].max_concurrent, 1);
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
    fn media_provider_cards_test_connection_and_open_inline_config_form(cx: &mut TestAppContext) {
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
                        "/api/v1/media/providers" => json!({
                            "providers": [{
                                "id": "studio",
                                "label": "Studio Media",
                                "description": "Local voice and music",
                                "enabled": true,
                                "available": true,
                                "capabilities": ["tts", "music"],
                                "settings": {"voice_model": "v1"},
                                "fields": [
                                    {"key": "voice_model", "label": "Model", "kind": "text"},
                                    {"key": "api_key", "label": "API Key", "kind": "secret"}
                                ]
                            }],
                            "defaults": {"tts": "studio"}
                        }),
                        "/api/v1/media/providers/studio/check" => {
                            json!({"ok": true, "message": "Studio Media reachable."})
                        }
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
                s.hub_open("/settings?section=workspace#media", w, cx);
            })
        });
        ui.run_until_parked();

        click(&mut ui, "media-provider-check-studio");
        assert!(
            calls
                .borrow()
                .iter()
                .any(|(m, p)| *m == Method::POST && p == "/api/v1/media/providers/studio/check")
        );

        click(&mut ui, "media-provider-configure-studio");
        ui.read(|cx| assert!(ws.read(cx).hub.tools.form.is_some()));
    }

    // Turning a feature off in Settings writes the switch, and the shell
    // takes the feature's pages out of navigation once the server agrees.
    #[gpui::test]
    fn features_tab_turns_a_feature_off_and_navigation_follows(cx: &mut TestAppContext) {
        use crate::shell::hub::{Destination, Route};
        cx.update(gpui_component::init);
        cx.update(crate::shell::install_menu);
        let writes = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(String, Value)>::new()));
        let recorded = writes.clone();
        let recorder_on = std::rc::Rc::new(std::cell::Cell::new(true));
        let state = recorder_on.clone();
        let mut view = None;
        let handle = cx.open_window(size(px(1100.), px(900.)), |w, cx| {
            let ws = cx.new(|cx| {
                let mut s = Workspace::new(w, cx);
                s.client = Some(crate::live::settings_fixture(cx, move |method, path, body| {
                    if method == Method::PUT {
                        recorded.borrow_mut().push((path.to_owned(), body.clone()));
                        state.set(body["enabled"] == true);
                    }
                    match path {
                        "/api/v1/features" | "/api/v1/features/recorder" => json!({"features": [
                            {"key": "recorder", "name": "Recorder",
                             "description": "Meeting and audio recordings.", "enabled": state.get()},
                            {"key": "evals", "name": "Eval Studio",
                             "description": "Eval suites.", "enabled": true}
                        ]}),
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
                s.settings_page("workspace", w, cx);
                s.set_pref_tab(3, cx);
            })
        });
        ui.run_until_parked();
        ui.read(|cx| assert!(ws.read(cx).shows(Route::Page(Destination::Recorder))));

        click(&mut ui, "feature-switch-recorder");
        assert_eq!(
            *writes.borrow(),
            [(
                "/api/v1/features/recorder".to_owned(),
                json!({"enabled": false})
            )]
        );
        assert!(!recorder_on.get());
        ui.read(|cx| {
            let s = ws.read(cx);
            assert!(!s.shows(Route::Page(Destination::Recorder)));
            assert!(s.shows(Route::Page(Destination::Evals)));
            assert!(
                s.hub
                    .notice
                    .as_deref()
                    .is_some_and(|n| n.starts_with("Recorder is off")),
                "{:?}",
                s.hub.notice
            );
        });

        // And back on, from the same switch.
        click(&mut ui, "feature-switch-recorder");
        assert_eq!(writes.borrow().last().unwrap().1, json!({"enabled": true}));
        ui.read(|cx| assert!(ws.read(cx).shows(Route::Page(Destination::Recorder))));
    }
}
