//! A Custom App owns the Home canvas. Only its inspector can take width
//! away from the native view, and changing panels never remounts WebKit.
use super::*;
use crate::shell::style as hig;

#[derive(Default, Copy, Clone, PartialEq, Eq)]
enum Panel {
    #[default]
    Chat,
    Code,
    Tools,
    Permissions,
    Settings,
}

use Panel::*;
const PANELS: [(Panel, &str, Glyph); 5] = [
    (Chat, "Chat", Glyph::MessagesSquare),
    (Code, "Code", Glyph::CodeXml),
    (Tools, "Tools", Glyph::Wrench),
    (Permissions, "Permissions", Glyph::Shield),
    (Settings, "Settings", Glyph::Settings),
];
const RAIL: f32 = 45.;

#[derive(Default)]
pub(super) struct Inspector {
    panel: Panel,
    open: bool,
    acknowledged: bool,
    slide: style::Slide,
    progress: f32,
    file: Option<String>,
    name: Option<Entity<InputState>>,
}

impl Workspace {
    pub(in crate::shell) fn in_app(&self) -> bool {
        self.route() == Some(Route::Home) && self.hub.home.app.is_some()
    }

    pub(in crate::shell) fn app_name(&self) -> String {
        let slug = self.hub.home.app.as_deref().unwrap_or_default();
        std::iter::once(self.hub.data("App"))
            .chain(self.hub.rows("Apps", "apps"))
            .find(|a| a["slug"] == slug && !field(a, "name").is_empty())
            .map(|a| string(a, "name"))
            .unwrap_or_else(|| slug.to_owned())
    }

    pub(super) fn reset_app(&mut self) {
        self.hub.pending.remove("App");
        self.hub.data.remove("App");
        self.hub.failed.retain(|k| *k != "App");
        self.hub.home.app = None;
        self.hub.home.inspector = Inspector::default();
        self.hub.notice = None;
        self.hub.confirmation = None;
        #[cfg(target_os = "macos")]
        self.close_custom_app();
    }

    fn missing_app_capabilities(&self) -> Vec<String> {
        let app = self.hub.data("App");
        [
            &app["capabilities"],
            &app["manifest"]["requested_capabilities"],
        ]
        .into_iter()
        .filter_map(Value::as_object)
        .flat_map(|v| v.keys())
        .filter(|k| k.starts_with("os.") || !cfg!(target_os = "macos"))
        .cloned()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
    }
    pub(super) fn app_loaded(&mut self, data: Value, w: &mut Window, cx: &mut Cx) {
        if !self.in_app() {
            return;
        }
        if data["slug"].as_str() != self.hub.home.app.as_deref() {
            self.hub.failed.push("App");
            return;
        }
        let previous = self.hub.data.get("App").unwrap_or(&Value::Null);
        if previous["capabilities"] != data["capabilities"] {
            self.hub.confirmation = None;
        }
        if previous["current_seq"] != data["current_seq"] {
            self.hub.home.inspector.file = None;
            self.hub.home.inspector.acknowledged = false;
        }
        if previous["name"] != data["name"] {
            let name = input("App name", w, cx);
            name.update(cx, |state, cx| {
                state.set_value(string(&data, "name"), w, cx)
            });
            self.hub.home.inspector.name = Some(name);
        }
        self.hub.data.insert("App", data);
        #[cfg(target_os = "macos")]
        if self.missing_app_capabilities().is_empty() || self.hub.home.inspector.acknowledged {
            self.sync_app(w, cx);
        } else {
            self.close_custom_app()
        }
        cx.notify();
    }

    fn reload_app(&mut self, w: &mut Window, cx: &mut Cx) {
        if let Some(slug) = self.hub.home.app.clone() {
            self.hub.notice = None;
            #[cfg(target_os = "macos")]
            self.close_custom_app();
            self.fetch_hub("App", format!("custom-apps/{slug}"), w, cx);
            cx.notify();
        }
    }

    pub(in crate::shell) fn animate_app_inspector(&mut self, still: bool, w: &mut Window) {
        if self.in_app() {
            let p = &mut self.hub.home.inspector;
            p.progress = p.slide.frame(p.open, still, w);
        }
    }

    pub(in crate::shell) fn toggle_app_inspector(&mut self, cx: &mut Cx) {
        let p = &mut self.hub.home.inspector;
        p.open = !p.open;
        cx.notify();
    }

    fn app_rail(&self, cx: &Cx) -> Div {
        let p = &self.hub.home.inspector;
        let mut rail = stack()
            .w(px(RAIL))
            .flex_none()
            .items_center()
            .pt(px(7.))
            .border_l_1()
            .border_color(rgb(style::LINE));
        for (tab, title, icon) in PANELS {
            let selected = p.open && p.panel == tab;
            rail = rail.child(
                div()
                    .rounded_md()
                    .when(selected, |v| v.bg(rgb(hig::SELECTED)))
                    .child(
                        tool(
                            title,
                            style::icon(icon, if selected { style::BLUE } else { MUTED }, 16.),
                        )
                        .debug_selector(move || format!("app-{title}"))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            let p = &mut s.hub.home.inspector;
                            p.open = !(p.open && p.panel == tab);
                            p.panel = tab;
                            cx.notify();
                        })),
                    ),
            );
        }
        rail
    }

    pub(super) fn app_screen(&self, slug: &str, width: f32, cx: &mut Cx) -> Div {
        let app = self.hub.data("App");
        let ready = app["slug"] == slug;
        let loading = self.hub.pending.contains_key("App");
        let header = row()
            .flex_none()
            .h(px(46.))
            .px_3()
            .border_b_1()
            .border_color(rgb(style::LINE))
            .child(
                button("app-home", "Home")
                    .text_color(rgb(MUTED))
                    .on_click(cx.listener(|s, _, w, cx| s.show_route(Route::Home, w, cx))),
            )
            .child(style::icon(Glyph::ChevronRight, MUTED, 13.))
            .child(label(self.app_name()).min_w_0().truncate())
            .when(ready, |v| {
                v.child(muted(format!("v{}", n(app, "current_seq"))))
            })
            .child(div().flex_1())
            .child(
                tool("Reload app", style::icon(Glyph::RefreshCw, MUTED, 15.))
                    .disabled(loading)
                    .on_click(cx.listener(|s, _, w, cx| s.reload_app(w, cx))),
            );
        let mut canvas = stack()
            .flex_1()
            .overflow_hidden()
            .debug_selector(|| "app-canvas".into());
        let headless = app["manifest"]["headless"] == true;
        let status = if headless {
            "This app runs in the background. Its tools are available in the inspector."
        } else if loading {
            "Loading app…"
        } else if !ready {
            "App unavailable. Reload to try again."
        } else if cfg!(target_os = "macos") {
            "Unable to start this version. Reload to try again."
        } else {
            "Custom App runtime requires macOS."
        };
        #[cfg(target_os = "macos")]
        let view = self.app_view();
        #[cfg(not(target_os = "macos"))]
        let view: Option<Div> = None;
        // Cocoa subviews draw above GPUI overlays. Leave the runtime alive
        // while the palette or narrow-window navigation owns the foreground.
        if self.palette.is_none() && !self.overlay_sidebar {
            canvas = match view {
                Some(view) => canvas.child(view),
                None => canvas
                    .items_center()
                    .justify_center()
                    .child(muted(status).p_4()),
            };
        }
        let missing = self.missing_app_capabilities();
        if ready && !headless && !missing.is_empty() && !self.hub.home.inspector.acknowledged {
            canvas =
                stack()
                    .flex_1()
                    .gap_3()
                    .p_5()
                    .child(label("Some features are unavailable on this desktop"))
                    .child(muted(missing.join(", ")))
                    .child(muted(
                        "Inspect the source and permissions without running the app.",
                    ))
                    .child(
                        row()
                            .flex_wrap()
                            .child(button("inspect-app", "Inspect permissions").on_click(
                                cx.listener(|s, _, _, cx| {
                                    s.hub.home.inspector.panel = Permissions;
                                    s.hub.home.inspector.open = true;
                                    cx.notify()
                                }),
                            ))
                            .when(cfg!(target_os = "macos"), |row| {
                                row.child(
                                    button("limited-app", "Open with limited features").on_click(
                                        cx.listener(|s, _, _w, cx| {
                                            s.hub.home.inspector.acknowledged = true;
                                            #[cfg(target_os = "macos")]
                                            s.sync_app(_w, cx);
                                            cx.notify()
                                        }),
                                    ),
                                )
                            }),
                    );
        }
        let p = &self.hub.home.inspector;
        let available = (width - RAIL).max(0.);
        let panel_width = if available < 650. {
            available
        } else {
            available
                .min(if p.panel == Code { 510. } else { 362. })
                .min(available - 320.)
        };
        let mut body = div()
            .flex()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .when(available >= 650. || !ready || p.progress < 1., |v| {
                v.child(canvas)
            });
        if p.progress > 0. && ready {
            let title = PANELS.iter().find(|(tab, _, _)| *tab == p.panel).unwrap().1;
            let content = self.app_panel(app, cx);
            body = body.child(
                style::sliding_pane(panel_width, p.progress).child(
                    stack()
                        .flex_none()
                        .h_full()
                        .w(px(panel_width))
                        .border_l_1()
                        .border_color(rgb(style::LINE))
                        .child(
                            row()
                                .h(px(46.))
                                .flex_none()
                                .px_3()
                                .border_b_1()
                                .border_color(rgb(style::LINE))
                                .child(label(title).flex_1())
                                .child(tool("Close app inspector", IconName::Close).on_click(
                                    cx.listener(|s, _, _, cx| s.toggle_app_inspector(cx)),
                                )),
                        )
                        .child(
                            stack()
                                .id(("app-panel", p.panel as usize))
                                .flex_1()
                                .overflow_y_scroll()
                                .child(content.flex_none().p_3()),
                        ),
                ),
            );
        }
        stack()
            .flex_1()
            .child(header)
            .child(body.when(ready, |v| v.child(self.app_rail(cx))))
    }
}

impl Workspace {
    fn app_panel(&self, app: &Value, cx: &mut Cx) -> Div {
        let slug = string(app, "slug");
        let panel = stack().gap_3();
        match self.hub.home.inspector.panel {
            Chat => {
                let space = app["space_id"]
                    .as_str()
                    .filter(|id| valid(id))
                    .map(str::to_owned);
                let recent = self
                    .pages
                    .iter()
                    .enumerate()
                    .rev()
                    .filter(|(_, d)| {
                        space.is_some()
                            && d.space_id == space
                            && d.existing.is_some()
                            && !d.deleted
                            && !d.archived
                            && !d.options.temporary
                    })
                    .map(|(i, d)| {
                        side_item(("app-chat", i), d.page.title.clone(), false)
                            .on_click(cx.listener(move |s, _, w, cx| s.navigate_to(i, true, w, cx)))
                    })
                    .collect::<Vec<_>>();
                panel
                    .child(label(format!("Ask {}", self.default_name())))
                    .child(muted(
                        "Open a conversation in a new tab and keep this app here.",
                    ))
                    .child(
                        button("new-app-chat", "New chat")
                            .primary()
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.new_in_space(space.clone(), w, cx);
                                let d = &s.pages[s.nav.current()];
                                d.editor.update(cx, |state, cx| {
                                    state.set_value(format!("About /apps/{slug} — "), w, cx)
                                });
                            })),
                    )
                    .when(!recent.is_empty(), |v| {
                        v.child(muted("Recent chats")).children(recent)
                    })
                    .child(self.home_feed(Some(&string(app, "slug")), cx))
            }
            Code => {
                let Some(files) = app["current"]["files"]
                    .as_object()
                    .filter(|m| !m.is_empty())
                else {
                    return panel.child(muted("No source files in this version."));
                };
                let selected = self
                    .hub
                    .home
                    .inspector
                    .file
                    .as_deref()
                    .filter(|key| files.contains_key(*key))
                    .or_else(|| {
                        app["manifest"]["entry"]
                            .as_str()
                            .filter(|key| files.contains_key(*key))
                    })
                    .unwrap_or_else(|| files.keys().next().unwrap());
                let list = files.keys().enumerate().map(|(i, key)| {
                    let file = key.clone();
                    side_item(("app-file", i), key.clone(), key == selected).on_click(cx.listener(
                        move |s, _, _, cx| {
                            s.hub.home.inspector.file = Some(file.clone());
                            cx.notify();
                        },
                    ))
                });
                let source = field(&app["current"]["files"], selected);
                let lang = selected.rsplit_once('.').map_or("", |(_, ext)| ext);
                let mut end = source.len().min(64 * 1024);
                while !source.is_char_boundary(end) {
                    end -= 1;
                }
                panel
                    .child(stack().children(list))
                    .when(end < source.len(), |v| {
                        v.child(muted("Showing the first 64 KB."))
                    })
                    .child(rich::source_code("app-source", &source[..end], lang))
            }
            Tools => {
                let tools = array(app, "mcp_tools");
                let scope = if app["manifest"]["tool_scope"] == "app_only" {
                    "App chats only"
                } else {
                    "Available in chats"
                };
                panel
                    .child(muted(format!(
                        "{} {} · {scope}",
                        tools.len(),
                        if tools.len() == 1 { "tool" } else { "tools" }
                    )))
                    .when(tools.is_empty(), |v| v.child(label("No tools registered")))
                    .children(tools.iter().map(|t| {
                        let mut entry = card()
                            .child(label(string(t, "name")))
                            .child(muted(string(t, "description")));
                        if let Some(args) = t["input_schema"]["properties"].as_object() {
                            for (key, arg) in args {
                                entry =
                                    entry.child(muted(format!("{key} · {}", field(arg, "type"))));
                            }
                        }
                        entry
                    }))
                    .when(!array(app, "schema").is_empty(), |v| {
                        v.child(label("Database")).children(
                            array(app, "schema").iter().map(|t| {
                                muted(format!("{} · {}", field(t, "name"), field(t, "type")))
                            }),
                        )
                    })
            }
            Permissions => self.app_permissions(app, cx),
            Settings => {
                let p = &self.hub.home.inspector;
                let mut settings = panel
                    .child(muted(format!("/apps/{slug} · v{}", n(app, "current_seq"))))
                    .child(label("App name"));
                if let Some(name) = &p.name {
                    let editor = name.clone();
                    settings = settings
                        .child(Input::new(name).aria_label("App name"))
                        .child(
                            button("rename-app", "Save name")
                                .disabled(self.client.is_none() || self.hub.busy)
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    let value = editor.read(cx).value();
                                    let name = value.trim();
                                    if !name.is_empty() && name != field(s.hub.data("App"), "name")
                                    {
                                        s.hub_write(
                                            Method::PATCH,
                                            format!("custom-apps/{slug}"),
                                            Some(json!({"name":name})),
                                            w,
                                            cx,
                                        );
                                    }
                                })),
                        );
                }
                settings
                    .child(muted(string(app, "description")))
                    .child(
                        button("app-permissions", "Manage permissions").on_click(cx.listener(
                            |s, _, _, cx| {
                                s.hub.home.inspector.panel = Permissions;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        button("reload-app", "Reload app")
                            .disabled(self.hub.pending.contains_key("App"))
                            .on_click(cx.listener(|s, _, w, cx| s.reload_app(w, cx))),
                    )
            }
        }
    }

    fn app_permissions(&self, app: &Value, cx: &Cx) -> Div {
        let mut body = stack().gap_3().child(muted(if cfg!(target_os="macos"){
            "This desktop supports scoped SQL, API and connector requests. Check the requested permissions below before running an app. Other bridge operations are unavailable."
        }else{"This build can inspect app details and permissions. Interactive custom apps need the Mac host."}));
        let slug = string(app, "slug");
        let mounts = app["mounts"].clone();
        body = body.child(button("app-vm", "Runtime and mounts…").on_click(
            cx.listener(move |s, _, w, cx| s.runtime_details(slug.clone(), mounts.clone(), w, cx)),
        ));
        let caps = &app["capabilities"];
        let requests = &app["manifest"]["requested_capabilities"];
        let keys = [caps, requests]
            .into_iter()
            .filter_map(Value::as_object)
            .flat_map(|m| m.keys())
            .collect::<std::collections::BTreeSet<_>>();
        if keys.is_empty() {
            return body.child(muted("No permissions requested."));
        }
        for (i, key) in keys.into_iter().enumerate() {
            let mut modes = row();
            for (j, (mode, title)) in [
                ("denied", "Deny"),
                ("requires_approval", "Ask"),
                ("allowed", "Allow"),
            ]
            .into_iter()
            .enumerate()
            {
                let current = caps[key] == mode;
                let key = key.clone();
                modes = modes.child(
                    button(("capability", i * 3 + j), title)
                        .disabled(self.client.is_none() || self.hub.busy)
                        .when(current, |b| b.bg(rgb(style::SELECTED)))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            let app = s.hub.data("App");
                            if app["capabilities"][&key] == mode {
                                return;
                            }
                            let mut all = app["capabilities"].clone();
                            all[&key] = json!(mode);
                            let slug = field(app, "slug");
                            s.ask(
                                format!("Set {key} to “{title}” for {slug}?"),
                                Method::PATCH,
                                format!("custom-apps/{slug}"),
                                Some(json!({"capabilities":all})),
                                cx,
                            );
                        })),
                );
            }
            body = body.child(
                card()
                    .child(label(key.clone()))
                    .when(caps[key].is_null(), |v| v.child(muted("No explicit rule")))
                    .child(modes),
            );
        }
        body
    }
}

#[cfg(feature = "snapshots")]
impl Workspace {
    pub(super) fn app_fixture(&mut self, w: &mut Window, cx: &mut Cx) {
        self.show_route(Route::Home, w, cx);
        let data = json!({
            "slug":"calendar-sync","name":"Calendar Sync","description":"Reconcile your calendars.","current_seq":4,
            "manifest":{"headless":true,"tool_scope":"app_only","entry":"index.ts"},
            "current":{"files":{"index.ts":"export const sync = () => true;"}},
            "mcp_tools":[{"name":"list_events","description":"Show upcoming events.","input_schema":{"properties":{"from":{"type":"string"}}}}],
            "capabilities":{"app.sql:read":"allowed","app.http:outbound":"requires_approval"}
        });
        self.hub.data.insert("Apps", json!({"apps":[data]}));
        self.hub_open("/apps/calendar-sync", w, cx);
        self.hub.pending.remove("App");
        self.app_loaded(data, w, cx);
        if let Ok(id) = std::env::var("VESPER_GPUI_PANEL")
            && let Some((tab, _, _)) = PANELS.iter().find(|(_, name, _)| *name == id)
        {
            self.hub.home.inspector.panel = *tab;
            self.hub.home.inspector.open = true;
        }
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn home_app_click_opens_one_canvas_and_panels_do_not_navigate(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1280.), px(780.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.app_fixture(w, cx);
            s.hub.appearance.still = true;
            s.show_route(Route::Home, w, cx);
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let view = view.unwrap();
    let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    // The app list follows the built-in destinations in Home.
    ui.simulate_event(ScrollEvent {
        position: point(px(100.), px(400.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(-2400.))),
        ..Default::default()
    });
    ui.run_until_parked();
    let item = ui.debug_bounds("home-app-0").expect("Home app link");
    assert!(item.center().y < px(775.), "{item:?}");
    ui.simulate_click(item.center(), Default::default());
    ui.run_until_parked();
    ui.update(|w, cx| {
        view.update(cx, |s, cx| {
            assert_eq!(s.hub.home.app.as_deref(), Some("calendar-sync"));
            s.hub.failed.clear();
            s.app_loaded(s.hub.rows("Apps", "apps")[0].clone(), w, cx);
            #[cfg(target_os = "macos")]
            assert!(s.hub.custom.is_none());
        })
    });
    ui.run_until_parked();
    assert!(ui.debug_bounds("hub-Open Calendar Sync").is_none());
    let original = ui.debug_bounds("app-canvas").unwrap();
    assert!(original.size.width > px(980.) && original.size.height > px(540.));
    for (tab, id) in [
        (Chat, "app-Chat"),
        (Code, "app-Code"),
        (Tools, "app-Tools"),
        (Permissions, "app-Permissions"),
        (Settings, "app-Settings"),
    ] {
        let button = ui.debug_bounds(id).unwrap();
        ui.simulate_click(button.center(), Default::default());
        ui.run_until_parked();
        ui.read(|cx| {
            let s = view.read(cx);
            assert!(s.in_app());
            let p = &s.hub.home.inspector;
            assert!(p.open && p.panel == tab);
        });
        assert!(ui.debug_bounds("app-canvas").unwrap().size.width < original.size.width);
        assert_eq!(ui.debug_bounds(id).unwrap().center(), button.center());
    }
    let button = ui.debug_bounds("app-Settings").unwrap();
    ui.simulate_click(button.center(), Default::default());
    ui.run_until_parked();
    assert_eq!(ui.debug_bounds("app-canvas").unwrap().size, original.size);
    ui.update(|w, cx| {
        view.update(cx, |s, cx| {
            let old = s.hub.data("App").clone();
            s.show_route(Route::Home, w, cx);
            s.app_loaded(old, w, cx);
            assert!(!s.in_app());
            assert!(s.hub.data("App").is_null());
        })
    });
}
impl Workspace {
    fn runtime_details(&mut self, slug: String, mounts: Value, w: &mut Window, cx: &mut Cx) {
        if !valid(&slug) {
            return;
        }
        self.inspect_resource("App runtime",format!("/api/v1/custom-apps/{slug}/vm"),w,cx,move|s,v,w,cx|{
            let detail=if v["available"]==true{format!("{} · {} active calls · {} mounts\n{}",field(&v,"state"),v["active_calls"],v["mount_count"],if v["allow_public"]==true{"Public network allowed"}else{"Private network only"})}else{"No runtime available on this node.".into()};
            let mut sh=Sheet::new(format!("{slug} · Runtime"),detail);
            if let Some(a)=mounts.as_object(){for (key,m) in a{sh=sh.line(key,m.as_str().unwrap_or("Unavailable"),w,cx)}}
            if v["available"]==true{for action in ["stop","restart"]{
                let slug=slug.clone();let mounts=mounts.clone();
                sh=sh.action(format!("{action}…"),move|s,_,w,cx|{
                    let slug=slug.clone();let mounts=mounts.clone();
                    let confirm=Sheet::new(format!("{action} {slug}?"),"This interrupts active calls for this app. Permissions stay unchanged.").action("Confirm",move|s,_,w,cx|{
                        let slug=slug.clone();let mounts=mounts.clone();
                        s.sheet_request(Method::POST,format!("/api/v1/custom-apps/{slug}/vm/{action}"),None,w,cx,move|s,_,w,cx|s.runtime_details(slug,mounts,w,cx));Ok(())
                    });s.show_sheet(confirm,w,cx);Ok(())
                });
            }}
            s.show_sheet(sh,w,cx)
        })
    }
}
