use super::*;
use vesper_client_shell::settings::settings_helpers::*;

impl Workspace {
    pub(super) fn workspace_settings(&self, cx: &Cx) -> Div {
        let runner = self.hub.data("Runner");
        let d = pref_body()
            .gap(px(16.))
            .child(self.pref_tabs(&["Setup & limits", "Media providers", "Web search"], cx));
        match self.pref_tab() {
            1 => return d.child(self.media_defaults(cx)),
            2 => return d.child(self.web_search_card(cx)),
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
            array(v, "runners")
                .iter()
                .map(|r| ShSetRunnerSlotInput {
                    backend: string(r, "backend"),
                    max_concurrent: r["slot_limit"]
                        .as_i64()
                        .unwrap_or(i64::MAX)
                        .min(n(r, "max_concurrent")),
                })
                .collect(),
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
        d
    }
}
