use super::*;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};

fn boundary(v: &Value) -> (&'static str, u32, Glyph) {
    match v["space_memory"].as_bool() {
        Some(true) => ("Isolated", BLUE, Glyph::Lock),
        Some(false) => ("Off", MUTED, Glyph::CircleMinus),
        None => ("Unknown", GOLD, Glyph::TriangleAlert),
    }
}
fn provider_flag(
    v: &Value,
    k: &'static str,
    title: &'static str,
    hint: String,
    i: usize,
    cx: &Cx,
) -> Div {
    let path = format!("local-models/providers/{}", field(v, "id"));
    let on = v[k] == true;
    pref_row()
        .child(setting(title, hint))
        .child(
            pref_switch((k, i), title, on).on_click(cx.listener(move |s, _, _, cx| {
                s.ask(
                    format!("{} {title}?", if on { "Disable" } else { "Enable" }),
                    Method::PATCH,
                    path.clone(),
                    Some(json!({(k):!on})),
                    cx,
                )
            })),
        )
}
impl Workspace {
    pub(super) fn local_providers(&self, cx: &Cx) -> Div {
        let locks = self.hub.data("Locks");
        let count = array(locks, "spaces").len() + array(locks, "personas").len();
        let mut d = pref_body().child(self.pref_tabs(
            &[
                "Providers",
                &format!("Local-only rules  {count}"),
                "Background tasks",
            ],
            cx,
        ));
        if self.pref_tab() == 1 {
            return d.child(self.privacy_locks(cx));
        }
        let background = self.pref_tab() == 2;
        if !background && self.desktop.preferences.is_object() {
            let af = &self.desktop.preferences["status"]["appleFoundation"];
            if af.is_object() {
                let available = af["available"] == true;
                let running = af["running"] == true;
                let base_url = field(af, "baseUrl").to_owned();
                let providers_now = self.hub.rows("Providers", "providers");
                let registered = providers_now
                    .iter()
                    .any(|p| p["kind"] == "apple_foundation");
                let subtitle = if !available && !field(af, "reason").is_empty() {
                    field(af, "reason").to_owned()
                } else if !base_url.is_empty() {
                    format!("Loopback OpenAI bridge at {base_url}")
                } else {
                    "On-device macOS FoundationModels loopback bridge.".to_owned()
                };
                let mut af_actions = row().flex_wrap().gap_2().child(
                    pref_button(link(
                        "af-bridge-toggle",
                        if running {
                            "Stop bridge"
                        } else {
                            "Start bridge"
                        },
                        cx,
                        |s, _, cx| {
                            s.preferences_request(json!({"system":"apple-foundation-toggle"}), cx)
                        },
                    ))
                    .debug_selector(|| "local-af-toggle".into()),
                );
                if !registered && !base_url.is_empty() {
                    let url_for_reg = base_url.clone();
                    af_actions = af_actions.child(
                        link("af-register", "Register provider", cx, move |s, w, cx| {
                            s.hub_write(
                                Method::POST,
                                "local-models/providers".into(),
                                Some(json!({
                                    "name": "Apple Foundation Models",
                                    "kind": "apple_foundation",
                                    "base_url": url_for_reg,
                                    "enabled": true,
                                })),
                                w,
                                cx,
                            )
                        })
                        .primary()
                        .disabled(self.saving_setting("Providers")),
                    );
                }
                d = d.child(
                    pref_group().child(
                        pref_row()
                            .min_h(px(70.))
                            .child(hig::icon(Glyph::Sparkles, BLUE, 18.))
                            .child(setting("Apple Intelligence (FoundationModels)", subtitle))
                            .child(pref_status(
                                if running { "Running" } else { "Stopped" },
                                if running { GREEN } else { MUTED },
                            ))
                            .child(af_actions),
                    ),
                );
            }
        }
        d = d.child(
            pref_header(if background {
                "Background tasks"
            } else {
                "Model providers"
            })
            .when(!background, |r| {
                r.child(
                    row()
                        .flex_wrap()
                        .gap_2()
                        .child(pref_button(link(
                            "preset-ollama",
                            "Ollama :11434",
                            cx,
                            |s, w, cx| {
                                s.hub_write(
                                    Method::POST,
                                    "local-models/providers".into(),
                                    Some(json!({
                                        "name": "Ollama",
                                        "kind": "ollama",
                                        "base_url": "http://127.0.0.1:11434",
                                        "enabled": true,
                                    })),
                                    w,
                                    cx,
                                )
                            },
                        )))
                        .child(pref_button(link(
                            "preset-mlx",
                            "MLX :8080",
                            cx,
                            |s, w, cx| {
                                s.hub_write(
                                    Method::POST,
                                    "local-models/providers".into(),
                                    Some(json!({
                                        "name": "MLX",
                                        "kind": "mlx",
                                        "base_url": "http://127.0.0.1:8080",
                                        "enabled": true,
                                    })),
                                    w,
                                    cx,
                                )
                            },
                        )))
                        .child(pref_button(link(
                            "preset-lmstudio",
                            "LM Studio :1234",
                            cx,
                            |s, w, cx| {
                                s.hub_write(
                                    Method::POST,
                                    "local-models/providers".into(),
                                    Some(json!({
                                        "name": "LM Studio",
                                        "kind": "openai_compat",
                                        "base_url": "http://127.0.0.1:1234/v1",
                                        "enabled": true,
                                    })),
                                    w,
                                    cx,
                                )
                            },
                        )))
                        .child(
                            link("new-provider", "+ Add provider…", cx, |s, w, cx| {
                                s.resource_form("local-models", Value::Null, w, cx)
                            })
                            .text_color(rgb(BLUE)),
                        ),
                )
            }),
        );
        let providers = self.hub.rows("Providers", "providers");
        if providers.is_empty() {
            d = d.child(meta(if self.hub.pending.contains_key("Providers") {
                "Loading providers…"
            } else if self.hub.failed.contains(&"Providers") {
                "Providers unavailable. Refresh to retry."
            } else {
                "Add a provider and test its connection to discover models."
            }))
        }
        for (i, v) in providers.iter().enumerate() {
            let id = field(v, "id");
            if !valid(id) {
                continue;
            }
            let name = field(v, "name");
            if background {
                d = d.child(pref_group().child(provider_flag(
                    v,
                    "background_tasks_local",
                    "Local background tasks",
                    format!("Use {name} for background tasks."),
                    i,
                    cx,
                )));
                continue;
            }
            let path = format!("local-models/providers/{id}");
            let probe = format!("{path}/probe");
            let state = match (v["enabled"] == true, field(v, "last_status")) {
                (false, _) => pref_status("Disabled", MUTED),
                (_, "ok") => pref_status("Available", GREEN),
                (_, "error") => pref_status("Test failed", GOLD),
                _ => pref_status("Not tested", MUTED),
            };
            let owner = cx.weak_entity();
            let old = v.clone();
            let more = button(("provider", i), "")
                .icon(Glyph::Ellipsis)
                .accessibility_label(format!("Manage {name}"))
                .dropdown_menu(move |menu, _, _| {
                    let (edit, toggle, delete) = (owner.clone(), owner.clone(), owner.clone());
                    let (v, path, del) = (old.clone(), path.clone(), path.clone());
                    let enabled = v["enabled"] == true;
                    let name = string(&v, "name");
                    menu.item(PopupMenuItem::new("Edit…").on_click(move |_, w, cx| {
                        let _ = edit.update(cx, |s, cx| {
                            s.resource_form("local-models", v.clone(), w, cx)
                        });
                    }))
                    .item(
                        PopupMenuItem::new(if enabled { "Disable" } else { "Enable" }).on_click(
                            move |_, _, cx| {
                                let _ = toggle.update(cx, |s, cx| {
                                    s.ask(
                                        if enabled {
                                            "Disable provider?"
                                        } else {
                                            "Enable provider?"
                                        }
                                        .into(),
                                        Method::PATCH,
                                        path.clone(),
                                        Some(json!({"enabled":!enabled})),
                                        cx,
                                    )
                                });
                            },
                        ),
                    )
                    .item(PopupMenuItem::new("Remove…").on_click(move |_, _, cx| {
                        let _ = delete.update(cx, |s, cx| {
                            s.ask(
                                format!("Remove {name}? This affects the connected workspace."),
                                Method::DELETE,
                                del.clone(),
                                None,
                                cx,
                            )
                        });
                    }))
                });
            let location = field(v, "base_url")
                .trim_start_matches("http://")
                .trim_start_matches("https://")
                .split('/')
                .next()
                .unwrap_or_default()
                .rsplit('@')
                .next()
                .unwrap_or_default();
            let info = format!("{}   ·   {}", field(v, "kind"), location);
            d = d.child(
                pref_group()
                    .child(
                        pref_row()
                            .min_h(px(74.))
                            .child(hig::icon(Glyph::Cpu, BLUE, 18.))
                            .child(setting(name, info))
                            .child(state)
                            .child(
                                pref_button(link(
                                    ("probe", i),
                                    "Test connection",
                                    cx,
                                    move |s, w, cx| {
                                        s.hub_write(Method::POST, probe.clone(), None, w, cx)
                                    },
                                ))
                                .disabled(self.saving_setting("Providers")),
                            )
                            .child(more),
                    )
                    .child(rule())
                    .child(self.local_tiers(v, cx).p_5())
                    .child(rule())
                    .child(provider_flag(
                        v,
                        "auto_fallback",
                        "Offline fallback",
                        format!("Use {name} when the cloud provider is unavailable."),
                        i,
                        cx,
                    )),
            );
        }
        if background {
            return d;
        }
        d = d.child(pref_header("Where requests run"));
        if !locks["spaces"].is_array() || !locks["personas"].is_array() {
            return d.child(pref_hint("Local-only rules unavailable.", GOLD));
        }
        for (key, what) in [("spaces", "Space"), ("personas", "persona")] {
            for (i, lock) in array(locks, key).iter().enumerate() {
                d=d.child(pref_group().bg(rgb(hig::SELECTED)).child(pref_row().child(hig::icon(Glyph::Lock,BLUE,18.))
                    .child(setting(&format!("{} is locked to local models",field(lock,"name")),format!("If no local model is available, requests for this {what} pause. They cannot use a cloud provider.")))
                    .child(pref_button(link((key,i),"Manage rules",cx,|s,_,cx|s.set_pref_tab(1,cx))))));
            }
        }
        d.child(pref_hint("Other Spaces can still use cloud models unless the selected persona has a local-only rule.",MUTED))
    }

    pub(super) fn space_settings(&self, cx: &Cx) -> Div {
        let p = &self.hub.tools.prefs;
        let filter = ["All memory settings", "Isolated", "Off", "Unknown"];
        let wide = self.roomy(cx);
        let mut d = pref_body().pt_4().child(
            row()
                .flex_wrap()
                .child(
                    self.pref_filter(cx)
                        .flex_1()
                        .min_w(rems(11.))
                        .max_w(px(548.)),
                )
                .child(div().flex_1())
                .child(models::picker(
                    "memory-filter".into(),
                    "Memory".into(),
                    filter[p.memory_filter],
                    filter.map(|v| (v.into(), v.into())).to_vec(),
                    false,
                    cx,
                    move |s, v, _, cx| {
                        s.hub.tools.prefs.memory_filter =
                            filter.iter().position(|k| *k == v).unwrap_or_default();
                        cx.notify()
                    },
                )),
        );
        let data = self.hub.data("Settings spaces");
        let fallback;
        let spaces = if data["spaces"].is_array() {
            array(data, "spaces")
        } else {
            fallback = self
                .spaces
                .iter()
                .map(|s| json!({"id":s.id,"name":s.name}))
                .collect::<Vec<_>>();
            fallback.as_slice()
        };
        if wide {
            d = d.child(
                row()
                    .px_5()
                    .gap_3()
                    .child(meta("Space").flex_1())
                    .child(meta("Memory").w(rems(10.)))
                    .child(meta("Memories").w(rems(8.)))
                    .child(meta("PR gates").w(rems(7.)))
                    .child(div().w(rems(5.))),
            )
        }
        let mut list = pref_group();
        let mut shown = 0;
        let mut unknown = vec![];
        for (i, space) in spaces.iter().enumerate() {
            let id = string(space, "id");
            let name = field(space, "name");
            let (memory, color, glyph) = boundary(space);
            if !self.matches_setting(name, cx)
                || p.memory_filter != 0 && memory != filter[p.memory_filter]
            {
                continue;
            }
            if memory == "Unknown" {
                unknown.push(name)
            }
            let repos = match space["repo_count"].as_i64() {
                Some(0) => "No repositories".into(),
                Some(1) => "1 repository".into(),
                Some(n) => format!("{n} repositories"),
                None => String::new(),
            };
            let count = space["memory_count"]
                .as_i64()
                .map_or("—".into(), |n| n.to_string());
            let preset = if space["pr_gates"].is_object() {
                string(&crate::shell::spaces::gate_policy(space), "preset")
            } else {
                "—".into()
            };
            let gate = match preset.as_str() {
                "off" => "Off",
                "fast" => "Fast",
                "standard" => "Standard",
                "strict" => "Strict",
                "custom" => "Custom",
                v => v,
            };
            list = list.when(shown > 0, |l| l.child(rule())).child(
                pref_row()
                    .min_h(px(76.))
                    .child(hig::icon(Glyph::Layers, BLUE, 18.))
                    .child(setting(name, repos))
                    .child(
                        row()
                            .when(wide, |r| r.w(rems(10.)))
                            .child(hig::icon(glyph, color, 15.))
                            .child(meta(memory).text_color(rgb(color))),
                    )
                    .child(if wide {
                        label(count).w(rems(8.))
                    } else {
                        meta(format!("Memories · {count}"))
                    })
                    .child(if wide {
                        label(gate.to_owned()).w(rems(7.))
                    } else {
                        meta(format!("PR gates · {gate}"))
                    })
                    .child(
                        link(("space", i), "Manage ›", cx, move |s, w, cx| {
                            s.manage_space(id.clone(), w, cx)
                        })
                        .text_color(rgb(BLUE))
                        .w(rems(5.)),
                    ),
            );
            shown += 1;
        }
        if shown == 0 {
            list = list.child(pref_row().child(meta(
                if self.hub.pending.contains_key("Settings spaces") {
                    "Loading Spaces…"
                } else if self.hub.failed.contains(&"Settings spaces") {
                    "Spaces unavailable."
                } else if spaces.is_empty() {
                    "No Spaces yet."
                } else {
                    "No matches."
                },
            )))
        }
        d = d.child(list).child(pref_hint(
            "Isolated memories stay inside their Space.",
            BLUE,
        ));
        if !unknown.is_empty() || self.hub.failed.contains(&"Settings spaces") {
            let msg = match unknown.as_slice() {
                [one] => format!("{one} didn’t return a memory status. Its setting is unchanged."),
                _ => "Some memory settings are unavailable. Nothing has changed.".into(),
            };
            d =
                d.child(row().child(pref_hint(msg, GOLD).flex_1()).child(
                    link("retry-spaces", "Retry", cx, Self::refresh_hub).text_color(rgb(BLUE)),
                ))
        }
        d
    }
}

#[cfg(test)]
#[test]
fn missing_memory_state_is_distinct_from_explicitly_disabled() {
    assert_eq!(boundary(&json!({})).0, "Unknown");
    assert_eq!(boundary(&json!({"space_memory":false})).0, "Off");
    assert_eq!(boundary(&json!({"space_memory":true})).0, "Isolated");
}
