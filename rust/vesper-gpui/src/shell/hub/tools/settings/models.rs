use super::*;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use std::collections::HashMap;
use vesper_client_shell::settings::subagent_tier_rules::*;

type Choices = Vec<(String, String)>;
type Rules = HashMap<String, ShSetSubagentTierModels>;

/// Keep stable identifiers separate from display labels, including saved IDs
/// that have since disappeared from the provider's catalog.
pub(in crate::shell) fn shared_picker(
    id: String,
    name: String,
    selected: &str,
    options: Choices,
    disabled: bool,
    cx: &Cx,
    change: impl Fn(&mut Workspace, String, &mut Window, &mut Cx) + 'static,
) -> AnyElement {
    menu((id, false), name, selected, options, disabled, cx, change)
}

pub(super) fn picker(
    id: String,
    name: String,
    selected: &str,
    options: Choices,
    disabled: bool,
    cx: &Cx,
    change: impl Fn(&mut Workspace, String, &mut Window, &mut Cx) + 'static,
) -> AnyElement {
    menu((id, true), name, selected, options, disabled, cx, change)
}

fn menu(
    (id, settings): (String, bool),
    name: String,
    selected: &str,
    options: Choices,
    disabled: bool,
    cx: &Cx,
    change: impl Fn(&mut Workspace, String, &mut Window, &mut Cx) + 'static,
) -> AnyElement {
    let title = options
        .iter()
        .find(|(key, _)| key == selected)
        .map_or(selected, |(_, label)| label.as_str());
    let owner = cx.weak_entity();
    let change = std::rc::Rc::new(change);
    let selected = selected.to_owned();
    let caption = if title.chars().count() > 23 {
        format!("{}…", title.chars().take(22).collect::<String>())
    } else {
        title.to_owned()
    };
    let control = button(SharedString::from(id), caption);
    let control = if settings {
        pref_button(control).min_w(rems(10.)).justify_between()
    } else {
        control.bg(rgb(hig::SELECTED)).text_color(rgb(BLUE))
    };
    control
        .dropdown_caret(true)
        .tooltip(format!("{name} · {title}"))
        .accessibility_label(format!("{name} · {title}"))
        .disabled(disabled || options.is_empty())
        .dropdown_menu(move |mut menu, _, _| {
            for (key, label) in &options {
                let owner = owner.clone();
                let change = change.clone();
                let current = key == &selected;
                let key = key.clone();
                menu = menu.item(PopupMenuItem::new(label.clone()).checked(current).on_click(
                    move |_, w, cx| {
                        if !current {
                            let _ = owner.update(cx, |s, cx| change(s, key.clone(), w, cx));
                        }
                    },
                ));
            }
            menu.scrollable(true)
        })
        .into_any_element()
}

fn catalog(group: &Value) -> Choices {
    let models = array(group, "models");
    let ids = models.iter().map(|m| string(m, "id")).collect();
    let labels = models.iter().map(|m| string(m, "label")).collect();
    sh_set_subagent_selectable_model_indices(ids, labels)
        .into_iter()
        .filter_map(|i| {
            let model = &models[i as usize];
            let id = string(model, "id");
            let label = field(model, "label");
            (!id.is_empty()).then(|| (id.clone(), if label.is_empty() { id } else { label.into() }))
        })
        .collect()
}

fn rules(v: &Value) -> Option<Rules> {
    match &v["subagent_tier_models"] {
        Value::Null if v.is_object() => Some(Rules::new()),
        raw => serde_json::from_value(raw.clone()).ok(),
    }
}

impl Workspace {
    pub(super) fn saving_setting(&self, key: &str) -> bool {
        self.hub.busy || self.hub.pending.contains_key(key) || self.hub.data(key).is_null()
    }

    // The endpoint replaces the entire map. Use the latest fetched rules and
    // serialize writes through the post-save refresh to preserve sibling picks.
    fn set_tier(
        &mut self,
        harness: &str,
        choice: Option<(&str, String)>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if self.saving_setting("Runner") {
            return;
        }
        let Some(current) = rules(self.hub.data("Runner")) else {
            return;
        };
        let next = match choice {
            Some((tier, id)) => {
                sh_set_subagent_setting_model(current, harness.into(), tier.into(), id)
            }
            None => sh_set_subagent_clearing_harness(current, harness.into()),
        };
        self.hub_write(
            Method::PUT,
            "runner/settings".into(),
            Some(json!({"subagent_tier_models":next})),
            w,
            cx,
        );
    }

    pub(super) fn routing_card(&self, cx: &Cx) -> Div {
        let runner = self.hub.data("Runner");
        let on = runner["subagent_tier_routing"] != false;
        let busy = self.saving_setting("Runner");
        let hint = if on {
            "Use the parent model with scaled effort, or set a model for each tier."
        } else {
            "Helpers inherit the parent model and effort. Explorers use their fast default. Chat Auto is separate."
        };
        let toggle = pref_switch("routing", "Automatic subagent routing", on)
            .accessibility_label("Automatic subagent tier routing")
            .disabled(busy)
            .on_click(cx.listener(move |s, _, w, cx| {
                s.hub_write(
                    Method::PUT,
                    "runner/settings".into(),
                    Some(json!({"subagent_tier_routing": !on})),
                    w,
                    cx,
                )
            }));
        #[cfg(all(test, feature = "snapshots"))]
        let toggle = toggle.debug_selector(|| "toggle-routing".to_owned());
        let mut panel = stack()
            .gap_3()
            .child(pref_header("Automatic subagent routing").child(toggle))
            .child(meta(hint));
        if !on {
            return panel;
        }
        let Some(rules) = rules(runner) else {
            return panel.child(muted(
                "Couldn’t read the current tier settings. Refresh to retry.",
            ));
        };
        let groups = self.hub.data("Models").as_array();
        let mut harnesses = sh_set_subagent_harnesses();
        harnesses.sort_by_key(|h| h.id != "codex");
        let active = self.hub.tools.prefs.harness.as_deref().unwrap_or("codex");
        let mut segments = row()
            .flex_wrap()
            .gap_0()
            .bg(rgb(hig::SUNKEN))
            .p(px(2.))
            .rounded(px(8.));
        for (i, h) in harnesses.iter().enumerate() {
            let key = h.id.clone();
            segments = segments.child(
                tab(("tier-harness", i), h.label.clone(), key == active)
                    .min_w(rems(8.))
                    .min_h(rems(1.75))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.hub.tools.prefs.harness = Some(key.clone());
                        cx.notify()
                    })),
            );
        }
        if let Some((i, harness)) = harnesses
            .into_iter()
            .enumerate()
            .find(|(_, h)| h.id == active)
        {
            let key = harness.id;
            let group = groups
                .into_iter()
                .flatten()
                .find(|g| g["harness"] == key)
                .unwrap_or(&Value::Null);
            let choices = catalog(group);
            let entry = rules.get(&key);
            let custom = sh_set_subagent_has_custom_rules(entry.cloned());
            let mut header = row().flex_wrap().child(segments).child(div().flex_1());
            let refresh_caption = if self.models_refreshing {
                "Refreshing…"
            } else {
                "Refresh models"
            };
            let refresh_btn = pref_button(
                button("settings-refresh-models", refresh_caption).icon(style::icon(
                    Glyph::RefreshCw,
                    MUTED,
                    13.,
                )),
            )
            .tooltip("Reload current models and effort levels from harnesses")
            .accessibility_label(refresh_caption)
            .disabled(self.models_refreshing || self.client.is_none())
            .on_click(cx.listener(|s, _, w, cx| s.refresh_models(w, cx)));
            #[cfg(all(test, feature = "snapshots"))]
            let refresh_btn = refresh_btn.debug_selector(|| "settings-refresh-models".to_owned());
            header = header.child(refresh_btn);
            if custom {
                let h = key.clone();
                header = header.child(
                    link(
                        ("reset-tiers", i),
                        format!("Reset {} tiers…", harness.label),
                        cx,
                        move |s, w, cx| s.set_tier(&h, None, w, cx),
                    )
                    .disabled(busy)
                    .accessibility_label(format!("Reset {} tiers", harness.label)),
                );
            }
            let mut block = pref_group().p_5().gap_4().child(header);
            let mut tiers = row().flex_wrap();
            let mut stale = false;
            for tier in ["deep", "standard", "fast"] {
                let title = sh_set_subagent_tier_label(tier.into());
                let id = sh_set_subagent_model_for_tier(tier.into(), entry.cloned());
                let missing = sh_set_subagent_is_stale_model(
                    Some(id.clone()),
                    array(group, "models")
                        .iter()
                        .map(|v| string(v, "id"))
                        .collect(),
                );
                stale |= missing;
                let mut options = vec![(String::new(), "Parent model".into())];
                options.extend(choices.iter().cloned());
                let h = key.clone();
                let control = picker(
                    format!("{key}-{tier}"),
                    format!("{} {title}", harness.label),
                    &id,
                    options,
                    busy || (choices.is_empty() && id.is_empty()),
                    cx,
                    move |s, id, w, cx| s.set_tier(&h, Some((tier, id)), w, cx),
                );
                tiers = tiers.child(
                    stack()
                        .gap_1()
                        .flex_1()
                        .min_w(rems(10.))
                        .child(muted(if missing {
                            format!("{title} · Unlisted")
                        } else {
                            title
                        }))
                        .child(control),
                );
            }
            block = block.child(tiers).child(rule()).child(meta(
                "The parent sets the effort ceiling. These choices do not change Chat Auto.",
            ));
            if stale {
                block = block.child(
                    muted("Unlisted models fall back to the parent model with scaled effort.")
                        .text_color(rgb(hig::ORANGE)),
                )
            }
            if let Some(err) = self.models_refresh_error {
                block = block.child(muted(err).text_color(rgb(hig::ORANGE)));
            }
            if choices.is_empty() {
                block = block.child(
                    if group["checking"] == true || self.hub.pending.contains_key("Models") {
                        muted("Checking available models…")
                    } else if self.hub.failed.contains(&"Models") {
                        muted("Model catalog unavailable. Refresh to retry.")
                    } else {
                        row()
                            .flex_wrap()
                            .child(muted("Connect a provider to choose models."))
                            .child(link(("connect-tier", i), "Credentials", cx, |s, w, cx| {
                                s.settings_page("secrets", w, cx)
                            }))
                    },
                );
            }
            panel = panel.child(block);
        }
        panel
    }

    pub(super) fn local_tiers(&self, v: &Value, cx: &Cx) -> Div {
        let mut options = Choices::new();
        for id in ["fast_model", "default_model", "deep_model"]
            .map(|k| field(v, k))
            .into_iter()
            .chain(array(v, "discovered_models").iter().map(|m| field(m, "id")))
        {
            if !id.is_empty() && !options.iter().any(|(k, _)| k == id) {
                options.push((id.into(), id.into()))
            }
        }
        let mut panel = stack().gap_2();
        if options.is_empty() {
            return panel.child(muted(
                "Test the connection to discover models or enter model IDs in Edit.",
            ));
        }
        let mut tiers = row().flex_wrap();
        for (tier, key) in [
            ("Deep", "deep_model"),
            ("Default", "default_model"),
            ("Fast", "fast_model"),
        ] {
            let mut choices = vec![(String::new(), "Automatic".into())];
            choices.extend(options.iter().cloned());
            let id = field(v, "id");
            let path = format!("local-models/providers/{id}");
            let control = picker(
                format!("local-{id}-{tier}"),
                format!("{} {tier}", field(v, "name")),
                field(v, key),
                choices,
                self.saving_setting("Providers"),
                cx,
                move |s, id, w, cx| {
                    s.hub_write(Method::PATCH, path.clone(), Some(json!({(key):id})), w, cx)
                },
            );
            tiers = tiers.child(
                stack()
                    .flex_1()
                    .min_w(rems(10.))
                    .gap_1()
                    .child(muted(tier))
                    .child(control),
            );
        }
        panel = panel.child(tiers);
        panel
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_uses_stable_ids_and_filters_orchestrators() {
        let group = json!({"models":[
            {"id":"first","label":"One"},
            {"id":"second","label":""},
            {"id":"orchestrator-v1","label":"Wrapper"},
            {"id":"wrapper","label":"Model Orchestrator"}
        ]});
        assert_eq!(
            catalog(&group),
            [
                ("first".into(), "One".into()),
                ("second".into(), "second".into())
            ]
        );
        assert!(rules(&json!({"subagent_tier_models":{"codex":{"deep":1}}})).is_none());
        assert!(rules(&Value::Null).is_none());
        for query in [
            "deep standard fast",
            "automatic model tier routing",
            "codex effort",
        ] {
            assert!(sh_set_route_matches_pane(
                "runners".into(),
                "Runners".into(),
                query.into()
            ));
        }
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn tier_edits_round_trip_without_replacing_other_harnesses(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut view = None;
        let handle = cx.open_window(size(px(1100.), px(860.)), |w, cx| {
            let ws = cx.new(|cx| {
                let mut s = Workspace::new(w, cx);
                let mut runner = json!({
                    "subagent_tier_routing": true,
                    "subagent_tier_models": {
                        "codex":{"deep":"original","fast":"mini"}, "claude-code":{"standard":"sonnet"}
                    }
                });
                let groups = json!([{"harness":"codex","models":[{"id":"original"},{"id":"mini"},{"id":"full"}]}]);
                s.client = Some(crate::live::settings_fixture(
                    cx,
                    move |method, path, body| match (method, path) {
                        (Method::GET, "/api/v1/runner") => runner.clone(),
                        (Method::GET, "/api/v1/chat-models") => groups.clone(),
                        (Method::PUT, "/api/v1/runner/settings") => {
                            assert_eq!(body.as_object().unwrap().len(), 1);
                            for (k, v) in body.as_object().unwrap() {
                                runner[k] = v.clone()
                            }
                            runner.clone()
                        }
                        _ => panic!("Unexpected request to {path}"),
                    },
                ));
                s.settings_page("runners", w, cx);
                s
            });
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let ws = view.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        let read =
            |ui: &mut VisualTestContext| ui.read(|cx| ws.read(cx).hub.data("Runner").clone());
        assert!(ui.debug_bounds("hub-mini").is_some());
        let deep = ui.debug_bounds("hub-original").unwrap().center();
        ui.simulate_click(deep, Default::default());
        ui.run_until_parked();
        ui.simulate_keystrokes("up enter");
        ui.run_until_parked();
        let custom = read(&mut ui)["subagent_tier_models"].clone();
        assert_eq!(
            custom,
            json!({"codex":{"fast":"mini","deep":"full"},"claude-code":{"standard":"sonnet"}})
        );
        for enabled in [false, true] {
            let button = "toggle-routing";
            let point = ui.debug_bounds(button).expect(button).center();
            ui.simulate_click(point, Default::default());
            ui.run_until_parked();
            let v = read(&mut ui);
            assert_eq!(v["subagent_tier_routing"], enabled);
            assert_eq!(v["subagent_tier_models"], custom);
            assert_eq!(ui.debug_bounds("hub-mini").is_some(), enabled);
        }
        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.set_tier("codex", Some(("fast", String::new())), w, cx)
            })
        });
        ui.run_until_parked();
        assert_eq!(
            read(&mut ui)["subagent_tier_models"]["codex"],
            json!({"deep":"full"})
        );
        ui.update(|w, cx| ws.update(cx, |s, cx| s.set_tier("codex", None, w, cx)));
        ui.run_until_parked();
        assert_eq!(
            read(&mut ui)["subagent_tier_models"],
            json!({"claude-code":{"standard":"sonnet"}})
        );
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn settings_refresh_button_reloads_model_catalog(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let refreshed = json!([
            {"harness":"codex","available":true,"models":[{"id":"gpt-new","label":"GPT New"}]}
        ]);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = calls.clone();
        let mut view = None;
        let handle = cx.open_window(size(px(1100.), px(860.)), |w, cx| {
            let ws = cx.new(|cx| {
                let mut s = Workspace::new(w, cx);
                let runner = json!({
                    "subagent_tier_routing": true,
                    "subagent_tier_models": {}
                });
                let initial = json!([
                    {"harness":"codex","available":true,"models":[{"id":"gpt-old","label":"GPT Old"}]}
                ]);
                let updated = refreshed.clone();
                let seen = seen.clone();
                s.client = Some(crate::live::settings_fixture(
                    cx,
                    move |method, path, _| match (method, path) {
                        (Method::GET, "/api/v1/runner") => runner.clone(),
                        (Method::GET, "/api/v1/chat-models") => initial.clone(),
                        (Method::POST, "/api/v1/chat-models/refresh") => {
                            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            updated.clone()
                        }
                        _ => panic!("Unexpected request to {path}"),
                    },
                ));
                s.settings_page("runners", w, cx);
                s
            });
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let ws = view.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        let point = ui
            .debug_bounds("settings-refresh-models")
            .expect("settings-refresh-models")
            .center();
        ui.simulate_click(point, Default::default());
        ui.run_until_parked();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        ui.read(|cx| {
            let s = ws.read(cx);
            assert_eq!(s.models, refreshed);
            assert_eq!(s.hub.data("Models"), &refreshed);
            assert_eq!(s.hub.notice.as_deref(), Some("Models refreshed."));
        });
    }
}
