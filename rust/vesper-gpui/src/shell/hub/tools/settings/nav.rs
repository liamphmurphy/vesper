use super::*;

fn groups() -> impl Iterator<Item = &'static [(&'static str, &'static str, &'static str)]> {
    PANES.chunk_by(|_, b| b.2.is_empty())
}
pub(super) fn group_index(key: &str) -> usize {
    groups()
        .position(|group| group.iter().any(|pane| pane.0 == key))
        .unwrap_or(0)
}

type Hit = (&'static str, &'static str, usize);
fn matches(query: &str) -> Vec<Hit> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return vec![];
    }
    let mut hits: Vec<_> = PANES
        .iter()
        .filter(|&&(key, name, _)| sh_set_route_matches_pane(key.into(), name.into(), q.clone()))
        .map(|&(key, name, _)| (key, name, 0))
        .collect();
    for (key, caption, aliases, tab) in [
        (
            "runners",
            "Automatic subagent tier routing",
            "deep standard fast parent model effort",
            0,
        ),
        ("runners", "Host folders", "workspace checkout", 1),
        ("runners", "Environment & cache", "toolbox storage", 2),
        (
            "local-models",
            "Offline models",
            "deep default fast local providers",
            0,
        ),
        ("local-models", "Local-only rules", "privacy locks", 1),
        (
            "prompt-templates",
            "Template scope",
            "slash commands variables preview",
            0,
        ),
        (
            "workspace",
            "Compaction",
            "context threshold concurrency",
            0,
        ),
        ("workspace", "Media providers", "image engine tts music", 1),
        ("workspace", "Web search", "", 2),
        ("personas", "Persona permissions", "approval PR gates", 0),
        ("spaces", "Space memory", "isolation", 0),
        ("mail", "Mail rules", "account delivery triage", 1),
        ("connectors", "Tool policies", "ask allow off", 0),
        ("appearance", "Palette", "colors theme contrast", 0),
        ("appearance", "Theme", "dark light system", 0),
        ("appearance", "Customize colors", "custom palette", 0),
        ("memory", "Saved memories", "forget", 1),
        ("shortcuts", "Global shortcuts", "hotkeys keyboard", 0),
        ("security", "Touch ID", "approvals", 0),
        ("notifications", "Quiet hours", "alerts sound", 0),
        (
            "general",
            "Server profiles",
            "remote server tailscale pairing runner",
            1,
        ),
    ] {
        if format!("{caption} {aliases}").to_lowercase().contains(&q) {
            hits.push((key, caption, tab))
        }
    }
    hits
}

impl Workspace {
    pub(in crate::shell::hub::tools) fn settings_side(&self, cx: &Cx) -> Div {
        let p = &self.hub.tools.prefs;
        let q = p.filter.read(cx).value();
        let mut d = stack().gap(px(3.)).child(
            div().px_1().mb_2().child(
                Input::new(&p.filter)
                    .small()
                    .prefix(hig::icon(Glyph::Search, MUTED, 14.))
                    .aria_label("Search settings"),
            ),
        );
        if !q.trim().is_empty() {
            let results = matches(&q);
            if results.is_empty() {
                return d.child(meta("No matches"));
            }
            for (i, (key, caption, tab)) in results.into_iter().enumerate() {
                d = d.child(
                    side_item_led(
                        ("pref-result", i),
                        caption,
                        p.destination.as_deref() == Some(caption),
                        hig::icon(pane_icon(key), MUTED, 15.),
                    )
                    .debug_selector(move || format!("settings-hit-{caption}"))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        let compact = s.sidebar_overlays(w.viewport_size().width.into());
                        s.settings_page(key, w, cx);
                        s.switch_pref_tab(tab, w, cx);
                        let p = &mut s.hub.tools.prefs;
                        p.destination = Some(caption.into());
                        p.search_result = true;
                        if compact {
                            s.overlay_sidebar = false
                        }
                        if caption == "Palette" {
                            s.focus_palette(w, cx)
                        } else {
                            w.focus(&s.focus, cx);
                        }
                        cx.notify()
                    })),
                );
            }
            return d;
        }
        for (i, group) in groups().enumerate() {
            let open = p.expanded[i];
            let title = group[0].2;
            d = d.child(
                Button::new(("pref-group", i))
                    .ghost()
                    .small()
                    .w_full()
                    .h_auto()
                    .min_h(rems(1.85))
                    .px_1()
                    .justify_start()
                    .accessibility_label(format!(
                        "{} {title}",
                        if open { "Collapse" } else { "Expand" }
                    ))
                    .child(hig::icon(
                        if open {
                            Glyph::ChevronDown
                        } else {
                            Glyph::ChevronRight
                        },
                        MUTED,
                        14.,
                    ))
                    .child(
                        meta(title)
                            .flex_1()
                            .text_color(rgb(if open { TEXT } else { MUTED }))
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .when(!open, |b| b.child(meta(group.len().to_string())))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.hub.tools.prefs.expanded[i] = !open;
                        cx.notify()
                    })),
            );
            if !open {
                continue;
            }
            for &(key, name, _) in group {
                let short = match key {
                    "secrets" => "Credentials",
                    "connectors" => "Connectors",
                    "calendar" => "Calendar",
                    "local-models" => "Local models",
                    _ => name,
                };
                d = d.child(
                    side_item_led(
                        key,
                        short,
                        p.page == key,
                        div().ml(px(10.)).child(hig::icon(
                            pane_icon(key),
                            if p.page == key { BLUE } else { MUTED },
                            16.,
                        )),
                    )
                    .min_h(rems(2.125))
                    .px(px(2.))
                    .accessibility_label(name)
                    .tooltip(name)
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.overlay_sidebar = false;
                        s.settings_page(key, w, cx)
                    })),
                );
            }
        }
        d
    }
    fn back_to_settings_results(&mut self, w: &mut Window, cx: &mut Cx) {
        self.sidebar_open = true;
        self.overlay_sidebar = self.sidebar_overlays(w.viewport_size().width.into());
        let p = &mut self.hub.tools.prefs;
        p.search_result = false;
        p.destination = None;
        p.target = None;
        p.filter.update(cx, |i, cx| i.focus(w, cx));
        cx.notify()
    }
    pub(in crate::shell) fn settings_key(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if event.keystroke.key == "escape"
            && self.hub.tools.prefs.search_result
            && self.hub.tools.sheet.is_none()
            && self.hub.tools.form.is_none()
            && self.hub.confirmation.is_none()
            && !self.searching
        {
            self.back_to_settings_results(w, cx);
            cx.stop_propagation()
        }
    }
    fn pane_action(&self, page: &'static str, cx: &Cx) -> Option<Button> {
        let title = match page {
            "you" => {
                return Some(pref_button(link(
                    "edit-profile",
                    "Edit profile…",
                    cx,
                    Self::edit_profile,
                )));
            }
            "prompt-templates" | "personas" => {
                return Some(
                    link(
                        "new-resource",
                        if page == "personas" {
                            "New persona…"
                        } else {
                            "New template…"
                        },
                        cx,
                        move |s, w, cx| s.resource_form(page, Value::Null, w, cx),
                    )
                    .icon(Glyph::Plus)
                    .primary(),
                );
            }
            "spaces" => {
                return Some(
                    link("add-space", "New Space…", cx, Self::create_space)
                        .icon(Glyph::Plus)
                        .primary(),
                );
            }
            "appearance" => {
                return Some(pref_button(link(
                    "customize-palette-header",
                    "Customize colors",
                    cx,
                    |s, w, cx| s.start_custom_palette(w, cx),
                )));
            }
            "memory" => {
                return Some(
                    link("new-memory-header", "New memory…", cx, |s, w, cx| {
                        s.resource_form("memory", Value::Null, w, cx)
                    })
                    .icon(Glyph::Plus)
                    .primary(),
                );
            }
            "secrets" | "connectors" | "mail" | "calendar" | "messaging-bridge"
            | "repositories" | "sign-in" => return None,
            "workspace" => "Advanced settings",
            "local-models" => "Model preferences",
            "runners" => "Manage runners",
            _ => return self.mac_action(page, cx),
        };
        Some(
            pref_button(link(
                "native-pref-editor",
                format!("{title}    ↗"),
                cx,
                move |s, _, cx| s.pref_editor(page, cx),
            ))
            .when(!host::managed(), |b| {
                b.disabled(true).tooltip("Requires Vesper’s Mac app")
            }),
        )
    }
    fn caption(&self, page: &str) -> String {
        let runner = self.hub.data("Runner");
        let server = &self.account.server;
        let caption = match page {
            "sign-in" if !server.is_empty() => {
                return format!("{server}   ·   Manage how you sign in from other devices.");
            }
            "backups" if self.desktop.embedded && !server.is_empty() => {
                return format!(
                    "Local instance   ·   {server}   ·   Scheduled exports and recovery"
                );
            }
            "companion" if !field(self.hub.data("Devices"), "host_name").is_empty() => {
                return format!(
                    "{}   ·   Manage which phones can connect to this Mac.",
                    field(self.hub.data("Devices"), "host_name")
                );
            }
            "runners" if runner.is_object() => {
                let queued = n(runner, "queued");
                return format!(
                    "Vesper workspace   ·   {} busy slots out of {}   ·   {queued} {} queued",
                    n(runner, "busy"),
                    n(runner, "slots"),
                    if queued == 1 { "task" } else { "tasks" }
                );
            }
            "you" => "Personal profile   ·   Vesper workspace",
            "appearance" => "This Mac   ·   Changes appear immediately",
            "memory" => "Automatic recall   ·   Controls which sources Vesper can use in answers",
            "prompt-templates" => {
                "Reusable prompts   ·   Type / in the composer to insert a template"
            }
            "personas" => "Workspace personas   ·   Choose defaults and review permissions",
            "secrets" => "Vesper workspace   ·   Access is limited by provider, Space and host.",
            "connectors" => "Vesper workspace   ·   Review which tools a persona can use.",
            "mail" => {
                "Mail triage   ·   Review what each mailbox will do before enabling live actions."
            }
            "calendar" => "This Mac and connected accounts",
            "messaging-bridge" => "Vesper workspace   ·   Messages from approved senders only",
            "repositories" => "GitHub   ·   Review access and push policies for each repository.",
            "workspace" => "Vesper   ·   These defaults apply across the workspace.",
            "local-models" => "This Mac   ·   Local providers and restrictions on cloud use",
            "runners" => "Vesper workspace   ·   Runner health and capacity",
            "spaces" => "Vesper workspace   ·   Review memory boundaries and pull request checks.",
            "sign-in" => "Manage how you sign in from other devices.",
            "general" => "This Mac   ·   Windows, tabs and startup behavior",
            "notifications" => "This Mac   ·   Alerts, sounds and quiet hours",
            "shortcuts" => "This Mac   ·   Global shortcuts work even when another app is active.",
            "files" => {
                "This Mac   ·   How Vesper handles files from Finder and links from other apps"
            }
            "workspaces" => "This Mac   ·   Apps used to open a workspace folder or edit a file",
            "power" => "This Mac   ·   Embedded server and local agent VMs",
            "backups" => "Local instance   ·   Scheduled exports and recovery",
            "security" => "This Mac   ·   Verify your identity before granting access.",
            "companion" => "Manage which phones can connect to this Mac.",
            "updates" => "Vesper for Mac   ·   Software updates for this installation",
            _ => "",
        };
        #[cfg(target_os = "linux")]
        let caption = caption
            .replace("This Mac", "This device")
            .replace("for Mac", "for Linux");
        caption.to_owned()
    }
    pub(in crate::shell::hub::tools) fn settings_screen(&self, width: f32, cx: &Cx) -> Div {
        let p = &self.hub.tools.prefs;
        let page = p.page;
        let name = PANES.iter().find(|v| v.0 == page).unwrap().1;
        let palette = p.destination.as_deref() == Some("Palette");
        let content = match page {
            "sign-in" => self.personal_pane(page, cx),
            "workspace" => self.workspace_settings(cx),
            "runners" => self.runner_settings(page, cx),
            "local-models" => self.local_providers(cx),
            "spaces" => self.space_settings(cx),
            _ => match group_index(page) {
                0 => self.personal_pane(page, cx),
                1 => self.integration_pane(page, cx),
                _ => self.mac_pane(page, cx),
            },
        };
        let pad = if width < 600. {
            16.
        } else if width < 900. {
            32.
        } else {
            40.
        };
        let frame = || stack().w_full().items_center().px(px(pad));
        let column = || stack().w_full().max_w(px(900.)).flex_none();
        let mut head = column().gap(px(12.)).py(px(17.));
        if p.search_result {
            let query = p.filter.read(cx).value();
            let count = matches(&query).len();
            head = head.child(
                row()
                    .child(
                        link(
                            "back-to-settings",
                            format!(
                                "{count} {} for “{query}”",
                                if count == 1 { "result" } else { "results" }
                            ),
                            cx,
                            Self::back_to_settings_results,
                        )
                        .icon(Glyph::ChevronLeft)
                        .text_color(rgb(BLUE)),
                    )
                    .child(div().flex_1())
                    .child(meta("Esc")),
            )
        }
        let title = stack()
            .flex_1()
            .min_w(rems(13.))
            .gap_1()
            .child(
                label(name)
                    .text_size(rems(if palette { 21. / 16. } else { 23. / 16. }))
                    .font_weight(FontWeight::BOLD),
            )
            .child(meta(if palette {
                "Theme · This Mac".into()
            } else {
                self.caption(page)
            }));
        head = head.child(
            row()
                .flex_wrap()
                .child(title)
                .when_some(self.pane_action(page, cx).filter(|_| !palette), |r, b| {
                    r.child(b.min_h(rems(2.)).px_4().text_size(rems(13. / 16.)))
                }),
        );
        let focus = p.target.as_ref().map_or("", |t| {
            t.persona_id
                .as_deref()
                .or(t.memory_focus_id.as_deref())
                .or(t.runner_run_id.as_deref())
                .or(t.secret_id.as_deref())
                .unwrap_or(&t.secrets_tab)
        });
        let id = SharedString::from(format!(
            "settings-{page}-{}-{palette}-{focus}",
            self.pref_tab()
        ));
        stack().flex_1().child(
            div()
                .id(id)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(frame().child(head))
                .child(rule())
                .child(
                    frame().child(
                        column()
                            .pt(px(
                                if matches!(
                                    page,
                                    "you"
                                        | "sign-in"
                                        | "personas"
                                        | "security"
                                        | "shortcuts"
                                        | "workspaces"
                                        | "files"
                                        | "calendar"
                                        | "messaging-bridge"
                                        | "companion"
                                        | "updates"
                                        | "prompt-templates"
                                        | "secrets"
                                ) {
                                    24.
                                } else {
                                    10.
                                },
                            ))
                            .pb_6()
                            .child(content),
                    ),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_cover_the_inventory_and_search_opens_the_matching_tab() {
        assert_eq!(groups().map(|g| g.len()).collect::<Vec<_>>(), [5, 6, 5, 10]);
        for (i, g) in groups().enumerate() {
            assert!(g.iter().all(|(key, _, _)| group_index(key) == i));
        }
        let hits = matches("  PALETTE  ");
        assert_eq!(hits.len(), 3);
        assert!(hits.contains(&("appearance", "Palette", 0)));
        assert!(matches("privacy locks").contains(&("local-models", "Local-only rules", 1)));
        assert!(matches("media providers").contains(&("workspace", "Media providers", 1)));
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn filters_and_tabs_survive_switching_and_escape_restores_search(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut view = None;
        let handle = cx.open_window(size(px(760.), px(748.)), |w, cx| {
            let ws = cx.new(|cx| Workspace::new(w, cx));
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let view = view.unwrap();
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.update(|w, cx| {
            view.update(cx, |s, cx| {
                s.settings_page("memory", w, cx);
                s.set_pref_tab(1, cx);
                s.hub
                    .tools
                    .prefs
                    .search
                    .update(cx, |i, cx| i.set_value("project", w, cx));
                s.settings_page("spaces", w, cx);
                assert_eq!(s.pref_tab(), 0);
                assert!(s.matches_setting("All", cx));
                s.settings_page("memory", w, cx);
                assert_eq!(s.pref_tab(), 1);
                assert!(s.matches_setting("Project docs", cx));
                assert!(!s.matches_setting("All", cx));
                s.settings_page("runners", w, cx);
                assert!(
                    !s.hub
                        .tools
                        .prefs
                        .keys()
                        .iter()
                        .any(|(k, _)| *k == "Runner storage")
                );
                s.switch_pref_tab(2, w, cx);
                assert!(
                    s.hub
                        .tools
                        .prefs
                        .keys()
                        .iter()
                        .any(|(k, _)| *k == "Runner storage")
                );
                s.hub.appearance.still = true;
                s.overlay_sidebar = true;
                s.hub
                    .tools
                    .prefs
                    .filter
                    .update(cx, |i, cx| i.set_value("palette", w, cx));
                cx.notify()
            })
        });
        visual.run_until_parked();
        let target = visual
            .debug_bounds("settings-hit-Palette")
            .unwrap()
            .center();
        visual.simulate_click(target, Default::default());
        visual.run_until_parked();
        visual.read(|cx| {
            let s = view.read(cx);
            assert!(!s.overlay_sidebar);
            assert_eq!(s.hub.tools.prefs.page, "appearance");
            assert_eq!(s.hub.tools.prefs.destination.as_deref(), Some("Palette"));
        });
        visual.simulate_keystrokes("escape");
        visual.run_until_parked();
        visual.read(|cx| {
            let s = view.read(cx);
            assert!(s.overlay_sidebar);
            assert!(s.hub.tools.prefs.destination.is_none());
            assert_eq!(
                s.hub.tools.prefs.filter.read(cx).value().as_ref(),
                "palette"
            );
        });
    }
}
