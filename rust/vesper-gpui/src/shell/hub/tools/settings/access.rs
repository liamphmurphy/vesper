use super::models::picker;
use super::*;
use vesper_client_chat::chat::composer_modes::cc_chat_picker_effort_label;

// Harness and model must be changed together. A model ID can exist on two
// harnesses, and the API rejects Auto paired with a specific harness.
fn persona_model_patch(revision: i64, key: &str) -> Value {
    let (harness, model) = key.split_once('/').unwrap_or(("", "auto"));
    json!({"revision":revision,"default_harness":harness,"default_model":model,"default_effort":"default"})
}

// Only the actual gate flags switch from false to true between these
// presets. Exclude other booleans such as auto-remediation and draft policy.
fn enabled_gates(policy: &Value) -> usize {
    let strict = crate::shell::spaces::gate_preset("strict");
    let off = crate::shell::spaces::gate_preset("off");
    strict
        .as_object()
        .into_iter()
        .flat_map(|o| o.keys())
        .filter(|key| strict[*key] == true && off[*key] == false && policy[*key] == true)
        .count()
}

impl Workspace {
    pub(super) fn persona_defaults(&self, v: &Value, cx: &Cx) -> Div {
        let id = field(v, "id");
        let rev = n(v, "revision");
        let harness = field(v, "default_harness");
        let model = field(v, "default_model");
        let busy = self.saving_setting("Personas");
        let mut choices = vec![(String::new(), "Auto".into())];
        let mut efforts = vec![(String::new(), "Automatic".into())];
        for g in self.hub.data("Models").as_array().into_iter().flatten() {
            let h = field(g, "harness");
            for m in array(g, "models") {
                let key = field(m, "id");
                if h.is_empty() || key.is_empty() {
                    continue;
                }
                let label = m["label"].as_str().filter(|v| !v.is_empty()).unwrap_or(key);
                choices.push((
                    format!("{h}/{key}"),
                    format!("{} · {label}", field(g, "label")),
                ));
                if h == harness && key == model {
                    for e in lines(m, "efforts") {
                        if !e.is_empty() && e != "default" {
                            efforts.push((e.clone(), cc_chat_picker_effort_label(e)));
                        }
                    }
                }
            }
        }
        let path = format!("personas/{id}");
        let selected = if model.is_empty() {
            String::new()
        } else {
            format!("{harness}/{model}")
        };
        let model_picker = picker(
            format!("model-{id}"),
            "Default model".into(),
            &selected,
            choices,
            busy || self.saving_setting("Models"),
            cx,
            move |s, key, w, cx| {
                s.hub_write(
                    Method::PATCH,
                    path.clone(),
                    Some(persona_model_patch(rev, &key)),
                    w,
                    cx,
                )
            },
        );
        let mut d = stack().gap_3().child(
            row()
                .flex_wrap()
                .child(label("Default model").flex_1())
                .child(model_picker),
        );
        if efforts.len() > 1 || !field(v, "default_effort").is_empty() {
            let path = format!("personas/{id}");
            let effort = picker(
                format!("effort-{id}"),
                "Reasoning effort".into(),
                field(v, "default_effort"),
                efforts,
                busy,
                cx,
                move |s, value, w, cx| {
                    s.hub_write(
                        Method::PATCH,
                        path.clone(),
                        Some(json!({"revision":rev,"default_effort":value})),
                        w,
                        cx,
                    )
                },
            );
            d = d.child(
                row()
                    .flex_wrap()
                    .child(label("Reasoning effort").flex_1())
                    .child(effort),
            );
        }
        if self.hub.tools.prefs.personal.expanded && v["capabilities"]["images"] == true {
            let options = [
                ("", "Workspace"),
                ("auto", "Auto"),
                ("codex", "Codex"),
                ("antigravity", "Antigravity"),
                ("gemini", "Gemini API"),
            ]
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect();
            let path = format!("personas/{id}");
            let caps = v["capabilities"].clone();
            let engine = picker(
                format!("engine-{id}"),
                "Image engine".into(),
                field(&v["capabilities"], "image_engine"),
                options,
                busy,
                cx,
                move |s, value, w, cx| {
                    let mut next = caps.clone();
                    next["image_engine"] = json!(value);
                    s.hub_write(
                        Method::PATCH,
                        path.clone(),
                        Some(json!({"revision":rev,"capabilities":next})),
                        w,
                        cx,
                    )
                },
            );
            d = d.child(
                stack()
                    .gap_1()
                    .items_start()
                    .child(muted("Image engine"))
                    .child(engine),
            );
        }
        d
    }

    pub(super) fn personas_pane(&self, cx: &Cx) -> Div {
        let state = &self.hub.tools.prefs.personal;
        let list = self
            .hub
            .rows("Personas", "personas")
            .iter()
            .filter(|v| valid(field(v, "id")) && self.matches_setting(field(v, "name"), cx))
            .collect::<Vec<_>>();
        if let Some(id) = self
            .hub
            .tools
            .prefs
            .target
            .as_ref()
            .and_then(|t| t.persona_id.as_deref())
            && !self
                .hub
                .rows("Personas", "personas")
                .iter()
                .any(|p| p["id"] == id)
        {
            return pref_row()
                .child(meta(if self.hub.pending.contains_key("Personas") {
                    "Opening persona…"
                } else {
                    "This persona is unavailable."
                }))
                .child(link("all-personas", "All personas", cx, |s, w, cx| {
                    s.settings_page("personas", w, cx)
                }));
        }
        let selected = list
            .iter()
            .copied()
            .find(|v| v["id"] == state.persona)
            .or_else(|| list.iter().copied().find(|v| v["is_default"] == true))
            .or_else(|| list.first().copied());
        let wide = self.roomy(cx);
        let mut roster = stack()
            .p_3()
            .gap_2()
            .child(self.pref_filter(cx))
            .when(wide, |d| {
                d.w(px(228.))
                    .flex_none()
                    .border_r_1()
                    .border_color(rgb(BORDER))
            })
            .when(!wide, |d| d.w_full().border_b_1().border_color(rgb(BORDER)));
        let Some(v) = selected else {
            return pref_group().child(roster.child(meta("No matching personas.")));
        };
        for (i, candidate) in list.into_iter().enumerate() {
            let name = string(candidate, "name");
            let id = string(candidate, "id");
            let active = v["id"] == id;
            let hint = if candidate["is_default"] == true {
                "Default"
            } else {
                field(candidate, "tone")
            };
            let id_sel = id.clone();
            roster = roster.child(
                Button::new(("persona", i))
                    .debug_selector(move || format!("persona-row-{id_sel}"))
                    .ghost()
                    .w_full()
                    .h(rems(3.5))
                    .rounded(px(8.))
                    .accessibility_label(name.clone())
                    .when(active, |b| b.bg(rgb(hig::SELECTED)))
                    .child(
                        row()
                            .w_full()
                            .child(character::badge(&name, candidate))
                            .child(
                                stack()
                                    .flex_1()
                                    .min_w_0()
                                    .child(label(name).truncate())
                                    .child(meta(hint.to_owned()).truncate()),
                            ),
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.hub.tools.prefs.target = None;
                        s.hub.tools.prefs.destination = None;
                        let p = &mut s.hub.tools.prefs.personal;
                        p.persona = id.clone();
                        p.expanded = false;
                        p.gates = false;
                        cx.notify()
                    })),
            );
        }
        let detail = self
            .persona_detail(v, cx)
            .when(wide, |d| d.flex_1())
            .min_w_0();
        pref_group()
            .when(wide, |d| d.flex_row().items_stretch())
            .child(roster)
            .child(detail)
    }
    fn persona_detail(&self, v: &Value, cx: &Cx) -> Div {
        let state = &self.hub.tools.prefs.personal;
        let base = format!("personas/{}", field(v, "id"));
        let old = v.clone();
        let header = row()
            .flex_wrap()
            .child(title_text(string(v, "name")).flex_1())
            .child(pref_button(link(
                "edit-persona",
                "Edit persona…",
                cx,
                move |s, w, cx| s.resource_form("personas", old.clone(), w, cx),
            )));
        let description = if field(v, "custom_instructions").is_empty() {
            string(v, "tone")
        } else {
            string(v, "custom_instructions")
        };
        let mut detail = stack()
            .gap_3()
            .p_5()
            .child(header)
            .child(meta(description).line_clamp(3))
            .child(self.persona_defaults(v, cx))
            .child(rule())
            .child(section_title("Capabilities"));
        for (key, name) in [
            ("code", "Repository access"),
            ("images", "Image generation"),
            ("stream_enabled", "Persona stream"),
            ("in_chat_list", "Chat switcher and @ menu"),
            ("suggest_followups", "Follow-up prompts"),
            ("svg", "Render SVG"),
            ("personas", "Propose personas"),
            ("workflows", "Propose workflows"),
            ("connectors", "Propose connectors"),
        ] {
            if !state.expanded && !matches!(key, "code" | "images" | "stream_enabled") {
                continue;
            }
            let (on, body) =
                if matches!(key, "stream_enabled" | "in_chat_list" | "suggest_followups") {
                    let on = v[key].as_bool().unwrap_or(match key {
                        "in_chat_list" | "suggest_followups" => true,
                        "stream_enabled" => v["is_default"] == true,
                        _ => false,
                    });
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

            detail = detail.child(
                row().child(label(name).flex_1()).child(
                    pref_switch(name, name, on)
                        .debug_selector(move || format!("persona-capability-{key}"))
                        .disabled(self.saving_setting("Personas"))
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
                ),
            );
        }
        detail = detail.child(row().justify_end().child(link(
            "show-capabilities",
            if state.expanded {
                "Fewer capabilities ‹"
            } else {
                "All capabilities ›"
            },
            cx,
            |s, _, _| s.hub.tools.prefs.personal.expanded ^= true,
        )));
        if state.expanded {
            let mut actions = row().flex_wrap();
            if v["is_default"] != true {
                let path = format!("{base}/default");
                actions = actions.child(link("set-default", "Set default", cx, move |s, w, cx| {
                    s.hub_write(Method::POST, path.clone(), None, w, cx)
                }));
            }

            let voice = v["voice"].clone();
            let rev = n(v, "revision");
            let path = base.clone();
            actions = actions.child(link("voice", "Voice…", cx, move |s, w, cx| {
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
            }));
            let nix_path = base.clone();
            let current_pkgs = lines(v, "nix_packages").join(", ");
            let current_policy = field(v, "nix_policy").to_owned();
            actions = actions
                .child(link(
                    "persona-nix",
                    "Sandbox packages…",
                    cx,
                    move |s, w, cx| {
                        let path = nix_path.clone();
                        s.form(
                            "MicroVM Nix packages",
                            "Save",
                            vec![
                                item(
                                    "Policy · allow, ask, or deny",
                                    if current_policy.is_empty() {
                                        "ask"
                                    } else {
                                        &current_policy
                                    },
                                ),
                                area("Packages · comma separated", current_pkgs.clone()),
                            ],
                            w,
                            cx,
                            move |s, f, w, cx| {
                                let policy =
                                    f["Policy · allow, ask, or deny"].trim().to_lowercase();
                                if !matches!(policy.as_str(), "allow" | "ask" | "deny") {
                                    return Err("Use allow, ask, or deny.".into());
                                }
                                s.hub_write(
                                    Method::PATCH,
                                    path.clone(),
                                    Some(json!({
                                        "revision": rev,
                                        "nix_policy": policy,
                                        "nix_packages": parts(&f["Packages · comma separated"]),
                                    })),
                                    w,
                                    cx,
                                );
                                Ok(())
                            },
                        )
                    },
                ))
                .child(link(
                    "persona-media",
                    "Media providers…",
                    cx,
                    |s, w, cx| s.hub_open("/settings?section=workspace#media", w, cx),
                ))
                .child(link("persona-memory", "Memories…", cx, |s, w, cx| {
                    s.settings_page("memory", w, cx)
                }));
            detail = detail.child(actions.child(remove_button(
                0,
                format!("{base}?revision={}", n(v, "revision")),
                string(v, "name"),
                cx,
            )));
        }
        let policy = crate::shell::spaces::gate_policy(v);
        let current = field(&policy, "preset");
        let enabled = enabled_gates(&policy);
        let mut preset = current.to_owned();
        if let Some(first) = preset.get_mut(0..1) {
            first.make_ascii_uppercase();
        }
        detail = detail
            .child(rule())
            .child(pref_header("Pull request checks").child(link(
                "edit-gates",
                if state.gates { "Done" } else { "Edit gates…" },
                cx,
                |s, _, _| s.hub.tools.prefs.personal.gates ^= true,
            )))
            .child(label(format!("{preset} · {enabled} gates enabled")).text_color(rgb(BLUE)));
        if state.gates {
            let mut gates = row().flex_wrap();
            for name in ["off", "fast", "standard", "strict"] {
                let path = base.clone();
                let body = json!({"revision":v["revision"],"pr_gates":crate::shell::spaces::gate_preset(name)});
                gates=gates.child(tab(format!("persona-gates-{name}"),name,current==name).disabled(self.hub.busy||current==name).on_click(cx.listener(move|s,_,_,cx|{
                        s.ask(format!("Replace this persona’s PR checks and limits with the {name} preset? Space rules are unchanged."),Method::PATCH,path.clone(),Some(body.clone()),cx)
                    })));
            }
            detail = detail.child(gates);

            let strict = crate::shell::spaces::gate_preset("strict");
            let off = crate::shell::spaces::gate_preset("off");
            if let Some(strict_map) = strict.as_object() {
                let mut gate_keys: Vec<&String> = strict_map
                    .keys()
                    .filter(|k| strict[*k] == true && off[*k] == false)
                    .collect();
                gate_keys.sort();
                for key in gate_keys {
                    let on = policy[key] == true;
                    let mut next_policy = policy.clone();
                    next_policy["preset"] = json!("custom");
                    next_policy[key] = json!(!on);
                    let path = base.clone();
                    let body = json!({"revision": v["revision"], "pr_gates": next_policy});
                    let title = key.replace('_', " ");
                    detail = detail.child(
                        row().child(label(title.clone()).flex_1()).child(
                            pref_switch(
                                SharedString::from(format!("persona-gate-{key}")),
                                &title,
                                on,
                            )
                            .disabled(self.hub.busy)
                            .on_click(cx.listener(
                                move |s, _, _, cx| {
                                    s.ask(
                                        format!(
                                            "{} PR check “{title}” for this persona?",
                                            if on { "Disable" } else { "Enable" }
                                        ),
                                        Method::PATCH,
                                        path.clone(),
                                        Some(body.clone()),
                                        cx,
                                    );
                                },
                            )),
                        ),
                    );
                }
            }
        }
        detail.child(meta("A Space can require additional checks."))
    }
}

#[cfg(test)]
#[test]
fn persona_auto_clears_harness_and_effort_and_model_ids_can_contain_slashes() {
    assert_eq!(
        persona_model_patch(4, "local/team/model"),
        json!({"revision":4,"default_harness":"local","default_model":"team/model","default_effort":"default"})
    );
    assert_eq!(
        persona_model_patch(5, ""),
        json!({"revision":5,"default_harness":"","default_model":"auto","default_effort":"default"})
    );
}

#[cfg(test)]
#[test]
fn persona_gate_totals_follow_overrides_without_counting_draft_or_push_policy() {
    let mut policy = crate::shell::spaces::gate_preset("standard");
    assert_eq!(enabled_gates(&policy), 8);
    policy["build"] = json!(false);
    assert_eq!(enabled_gates(&policy), 7);
    assert_eq!(enabled_gates(&crate::shell::spaces::gate_preset("off")), 0);
}
