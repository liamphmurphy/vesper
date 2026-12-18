//! Local machines are owned by VesperHost. Never use a local id as a
//! server desktop route, including when the two inventories overlap.
use super::*;
use crate::shell::host;
use std::sync::{Arc, LazyLock};

static COMPUTER: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("computer.svg").to_vec(),
    ))
});
static DISC: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("disc.svg").to_vec(),
    ))
});

fn machine_icon(v: &Value, mark: Glyph, color: u32) -> AnyElement {
    static UBUNTU: LazyLock<Arc<Image>> = LazyLock::new(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Svg,
            include_bytes!("ubuntu.svg").to_vec(),
        ))
    });
    static FEDORA: LazyLock<Arc<Image>> = LazyLock::new(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Svg,
            include_bytes!("fedora.svg").to_vec(),
        ))
    });
    let art = match field(v, "distribution") {
        "Ubuntu" => UBUNTU.clone(),
        "Fedora" => FEDORA.clone(),
        _ => return hig::tile(mark, color, 36.).into_any_element(),
    };
    img(art).size(px(36.)).flex_none().into_any_element()
}

fn state_label(state: &str) -> Div {
    let (mark, color) = match state {
        "running" | "runner online" => ("●", GREEN),
        "suspended" | "paused" => ("Ⅱ", GOLD),
        "failed" | "error" => ("!", RED),
        _ => ("○", MUTED),
    };
    let mut text = state.to_owned();
    if let Some(first) = text.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    meta(format!("{mark}  {text}"))
        .text_color(rgb(color))
        .flex_none()
}

fn hardware(v: &Value) -> String {
    let (cpu, mb) = (n(v, "cpus"), n(v, "memory_mb"));
    if cpu <= 0 || mb <= 0 {
        return String::new();
    }
    let memory = if mb % 1024 == 0 {
        format!("{} GB", mb / 1024)
    } else {
        format!("{mb} MB")
    };
    format!("{cpu} CPU{} · {memory}", if cpu == 1 { "" } else { "s" })
}

fn source_button(iso: bool, available: bool, hint: &str, compact: bool, cx: &Cx) -> Button {
    let (id, name, art) = if iso {
        ("install-iso", "Install from ISO", DISC.clone())
    } else {
        ("new-linux", "New Linux desktop", COMPUTER.clone())
    };
    let button = Button::new(id)
        .ghost()
        .accessibility_label(name)
        .tooltip(hint.to_owned())
        .h_auto()
        .min_h(px(if compact { 86. } else { 120. }))
        .min_w_0()
        .map(|b| if compact { b.w_full() } else { b.flex_1() })
        .justify_start()
        .p_4()
        .gap_3()
        .rounded(px(13.))
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER))
        .child(
            img(art)
                .size(px(if compact { 49. } else { 67. }))
                .flex_none(),
        )
        .child(
            stack()
                .gap_1()
                .flex_1()
                .text_color(rgb(TEXT))
                .child(section_title(name))
                .child(meta(hint.to_owned()).font_weight(FontWeight::NORMAL)),
        )
        .child(hig::icon(Glyph::ChevronRight, BLUE, 16.))
        .disabled(!available)
        .on_click(cx.listener(move |s, _, w, cx| {
            if iso {
                s.machine_command("vm-install", cx)
            } else {
                s.new_desktop(w, cx)
            }
            cx.notify()
        }));
    #[cfg(all(test, feature = "snapshots"))]
    let button = button.debug_selector(move || id.to_owned());
    button
}

fn machine_action(v: &Value, state: &str, here: bool, available: bool, cx: &Cx) -> Button {
    let id = string(v, "id");
    let valid_id = valid(&id);
    let key = SharedString::from(format!("machine-{here}-{id}"));
    if here {
        let (label, command) = match state {
            "suspended" => ("Resume", "vm-start"),
            "stopped" | "failed" => ("Start", "vm-start"),
            _ => ("Open", "vm-open"),
        };
        link(key, label, cx, move |s, _, cx| {
            if valid(&id) {
                s.machine_command(&format!("{command} {id}"), cx)
            }
        })
        .disabled(!available || !valid_id)
    } else if matches!(state, "stopped" | "error") {
        change(
            key,
            "Start",
            cx,
            format!("Start {}?", title(v)),
            Method::POST,
            format!("desktops/{id}/start"),
            None,
        )
        .disabled(!available || !valid_id)
    } else {
        link(key, "Open", cx, move |s, w, cx| {
            s.open_page(Desktops, &id, w, cx)
        })
        .disabled(!available || !valid_id)
    }
}

fn machine_row(
    v: &Value,
    state: &str,
    here: bool,
    subtitle: &str,
    width: f32,
    action: Button,
) -> Div {
    let terminal = v["default_mode"] == "terminal";
    let mark = if terminal {
        Glyph::Terminal
    } else {
        Glyph::Monitor
    };
    let color = if terminal {
        GREEN
    } else if here {
        GOLD
    } else {
        BLUE
    };
    let mut info = stack()
        .flex_1()
        .child(label(title(v)).truncate())
        .child(muted(subtitle.to_owned()).truncate());
    if width < 530. {
        info = info.child(state_label(state));
    }
    row()
        .py_3()
        .gap_3()
        .border_b_1()
        .border_color(rgb(hig::LINE))
        .child(machine_icon(v, mark, color))
        .child(info)
        .when(width >= 650., |r| r.child(meta(hardware(v)).w(rems(9.))))
        .when(width >= 530., |r| r.child(state_label(state).w(rems(7.))))
        .child(
            action
                .w(rems(5.))
                .tooltip(title(v))
                .bg(rgb(if state == "running" {
                    hig::SELECTED
                } else {
                    hig::RAISED
                }))
                .when(state == "running", |b| b.text_color(rgb(BLUE))),
        )
}

impl Workspace {
    pub(in crate::shell::hub) fn init_desktop_search(&mut self, w: &mut Window, cx: &mut Cx) {
        self.hub
            .tools
            .pages
            .filters
            .entry(Desktops)
            .or_insert_with(|| search("Search", w, cx));
    }

    pub(in crate::shell::hub) fn machine_command(&mut self, command: &str, cx: &mut Cx) {
        if !host::machine_request(command, cx) {
            self.desktop.local_machines = Value::Null;
            self.hub.notice =
                Some("Couldn’t reach Mac services. Refresh Desktops to try again.".into());
        }
    }

    pub(super) fn machine_list(&self, width: f32, cx: &Cx) -> Div {
        let cap = &self.hub.data("Desktops")["capabilities"];
        let online = cap["available"] == true;
        let local = &self.desktop.local_machines;
        let supported = local["available"] == true;
        let scale = (f32::from(gpui_component::Theme::global(cx).font_size) / 16.).max(1.);
        let width = width.min(1080.) / scale;
        let compact = width < 716.;
        let mut page = stack().gap_3().child(
            row()
                .flex_wrap()
                .child(hig::icon(Glyph::Monitor, BLUE, 19.))
                .child(section_title("Desktops").flex_1())
                .child(state_label(if online {
                    "runner online"
                } else if cap.is_null() {
                    "runner unavailable"
                } else {
                    "runner offline"
                }))
                .child(self.tool_actions(Route::Page(Desktops), cx)),
        );
        let iso_hint = if supported {
            "Boot an ARM64 installer on this Mac."
        } else if !host::managed() {
            "Available in the Vesper app on Mac."
        } else if local.is_null() {
            "Waiting for Mac services…"
        } else {
            "This Mac can’t run virtual machines."
        };
        let linux_hint = if online {
            "Use the built-in image on your runner."
        } else if !field(cap, "note").is_empty() {
            field(cap, "note")
        } else {
            "Reconnect the runner to use built-in Linux."
        };
        page = page.child(
            (if compact {
                stack()
            } else {
                row().items_stretch()
            })
            .gap_3()
            .my_2()
            .child(source_button(false, online, linux_hint, compact, cx))
            .child(source_button(true, supported, iso_hint, compact, cx)),
        );
        let filter = self.hub.tools.pages.filters.get(&Desktops);
        let query = filter
            .map(|i| i.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        let running = self.section(Desktops) == 1;
        let mut controls = row()
            .flex_wrap()
            .child(section_title("Machines"))
            .child(div().flex_1());
        for (i, name) in ["All", "Running"].into_iter().enumerate() {
            controls = controls.child(
                tab(("machine-filter", i), name, i == self.section(Desktops)).on_click(
                    cx.listener(move |s, _, _, cx| {
                        s.hub.tools.pages.section.insert(Desktops, i);
                        cx.notify()
                    }),
                ),
            );
        }
        page = page.child(controls.when_some(filter, |r, input| {
            r.child(
                div()
                    .w(rems(10.))
                    .child(Input::new(input).aria_label("Search machines").small()),
            )
        }));
        if n(local, "unreadable") > 0 {
            page = page.child(
                meta("Some machines couldn’t be loaded. Open Manage local VMs for details.")
                    .text_color(rgb(GOLD)),
            );
        }
        let mut any = false;
        for (here, heading, entries) in [
            (true, "On this Mac", array(local, "machines")),
            (false, "On the runner", self.entries(Desktops)),
        ] {
            let mut group = stack();
            let mut count = 0;
            for v in entries {
                let state = if !here && !online {
                    "offline".into()
                } else {
                    field(v, "state").to_lowercase()
                };
                let terminal = v["default_mode"] == "terminal";
                let subtitle = if here {
                    format!("{} · ARM64", field(v, "os"))
                } else if v["os"] == "linux" {
                    format!(
                        "Built-in Linux · {}",
                        if terminal { "Terminal" } else { "Desktop" }
                    )
                } else {
                    string(v, "os")
                };
                if running && state != "running"
                    || !format!("{} {subtitle}", title(v))
                        .to_lowercase()
                        .contains(&query)
                {
                    continue;
                }
                let action =
                    machine_action(v, &state, here, if here { supported } else { online }, cx);
                group = group.child(machine_row(v, &state, here, &subtitle, width, action));
                count += 1;
            }
            if count > 0 {
                any = true;
                page = page.child(
                    stack()
                        .mt_2()
                        .child(
                            row()
                                .pb_2()
                                .child(hig::icon(
                                    if here { Glyph::Monitor } else { Glyph::Cpu },
                                    MUTED,
                                    16.,
                                ))
                                .child(meta(heading).font_weight(FontWeight::SEMIBOLD))
                                .child(muted(count.to_string())),
                        )
                        .child(rule())
                        .child(group),
                );
            }
        }
        if !any {
            page = page.child(if running || !query.is_empty() {
                row()
                    .flex_wrap()
                    .child(meta("No matching machines"))
                    .child(link(
                        "reset-machines",
                        "Show all machines",
                        cx,
                        |s, w, cx| {
                            s.hub.tools.pages.section.remove(&Desktops);
                            if let Some(input) = s.hub.tools.pages.filters.get(&Desktops) {
                                input.update(cx, |i, cx| i.set_value("", w, cx))
                            }
                        },
                    ))
            } else {
                meta("No machines yet. Choose a source above to get started.")
            });
        }
        page
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn desktop_sources_and_recovery_for_each_harness(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    for (i, h) in crate::live::chat_catalog_fixture()
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let mut view = None;
        let handle = cx.open_window(
            size(px(if i % 2 == 0 { 1280. } else { 760. }), px(1000.)),
            |w, cx| {
                cx.set_global(host::MachineCommands(Default::default()));
                let ws = cx.new(|cx| Workspace::new(w, cx));
                ws.update(cx, |s, cx| {
                    if i % 2 == 0 {
                        s.change_appearance(
                            json!({"appearance":{"mode":"dark","textSize":"default"}}),
                            w,
                            cx,
                        );
                    } else {
                        s.change_appearance(
                            json!({"appearance":{"mode":"light","textSize":"xxxlarge"}}),
                            w,
                            cx,
                        );
                        s.hub.appearance.contrast = true;
                    }
                    s.pages[0].options.harness = Some(string(h, "harness"));
                    s.hub.appearance.still = true;
                    s.open_page(Desktops, "", w, cx);
                    s.page_fixture(Desktops);
                    s.hub.data.get_mut("Desktops").unwrap()["capabilities"]["available"] =
                        false.into();
                });
                view = Some(ws.clone());
                gpui_component::Root::new(ws, w, cx)
            },
        );
        let ws = view.unwrap();
        let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        let click = |ui: &mut gpui::VisualTestContext, name: &'static str| {
            let pos = ui
                .debug_bounds(name)
                .unwrap_or_else(|| panic!("missing {name}"))
                .center();
            ui.simulate_click(pos, Default::default());
            ui.run_until_parked();
        };
        click(&mut ui, "new-linux");
        ui.read(|cx| assert!(ws.read(cx).hub.tools.form.is_none()));
        click(&mut ui, "install-iso");
        ui.read(|cx| {
            assert_eq!(
                cx.global::<host::MachineCommands>().0.borrow().as_slice(),
                ["vm-install"]
            )
        });
        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.hub.data.get_mut("Desktops").unwrap()["capabilities"]["available"] = true.into();
                s.hub.tools.pages.filters[&Desktops]
                    .update(cx, |i, cx| i.set_value("Fedora", w, cx));
                cx.notify();
            })
        });
        ui.run_until_parked();
        click(&mut ui, "hub-Running");
        assert!(ui.debug_bounds("hub-Resume").is_none());
        click(&mut ui, "hub-Show all machines");
        if i % 2 == 0 {
            click(&mut ui, "hub-Resume");
            ui.read(|cx| {
                assert_eq!(
                    cx.global::<host::MachineCommands>()
                        .0
                        .borrow()
                        .last()
                        .unwrap(),
                    "vm-start local2"
                )
            });
            ui.update(|w, cx| {
                ws.update(cx, |s, cx| {
                    s.hub.tools.pages.filters[&Desktops]
                        .update(cx, |i, cx| i.set_value("Build", w, cx));
                    cx.notify();
                })
            });
            ui.run_until_parked();
            click(&mut ui, "hub-Start");
            ui.update(|_, cx| {
                ws.update(cx, |s, cx| {
                    assert_eq!(
                        s.hub
                            .confirmation
                            .take()
                            .unwrap_or_else(|| panic!("no start confirmation at index {i}"))
                            .path,
                        "desktops/two/start"
                    );
                    cx.notify();
                })
            });
            ui.run_until_parked();
        }
        click(&mut ui, "new-linux");
        click(&mut ui, "hub-Terminal");
        ui.update(|_, cx| {
            ws.update(cx, |s, cx| {
                let form = s.hub.tools.form.as_ref().unwrap();
                assert_eq!(form.title, "New Linux desktop");
                assert_eq!(form.line("Open as", cx), "terminal");
            })
        });
    }
}
