use super::*;

fn quiet_hours(cfg: &Value) -> String {
    if cfg["quiet_hours_enabled"] != true {
        return "Off".into();
    }
    let time = |key| {
        let raw = field(cfg, key);
        raw.parse::<jiff::civil::Time>()
            .map(|t| t.strftime("%-I:%M %p").to_string())
            .unwrap_or_else(|_| raw.to_owned())
    };
    format!(
        "{} – {}",
        time("quiet_hours_start"),
        time("quiet_hours_end")
    )
}

impl Workspace {
    fn caldav_form(&mut self, v: Value, w: &mut Window, cx: &mut Cx) {
        let (title, action) = if v.is_null() {
            ("Connect CalDAV", "Connect")
        } else {
            ("Edit CalDAV", "Save")
        };
        self.form(
            title,
            action,
            vec![
                item("Name", field(&v, "name")),
                item("CalDAV URL", field(&v, "caldav_url")),
                item("Username", field(&v, "username")),
                Field("Password", String::new(), 0),
            ],
            w,
            cx,
            move |s, f, w, cx| {
                let mut data = json!({
                    "kind":"caldav",
                    "name":required(&f["Name"])?,
                    "caldav_url":required(&f["CalDAV URL"])?,
                    "username":f["Username"],
                    "password":f["Password"],
                    "color":v["color"].as_str().unwrap_or("#548bff"),
                    "enabled":v["enabled"]!=false
                });
                if v.is_object() {
                    data["id"] = v["id"].clone()
                }
                s.hub_write(Method::POST, "calendar/sources".into(), Some(data), w, cx);
                Ok(())
            },
        )
    }

    pub(super) fn calendar_settings(&self, cx: &Cx) -> Div {
        let sources = self.hub.rows("Calendars", "sources");
        let mut d = pref_body();
        if let Some(v) = sources.iter().find(|v| {
            v["enabled"] != false && v["kind"] == "caldav" && !field(v, "last_error").is_empty()
        }) {
            let old = v.clone();
            d = d.child(caution_banner(
                &format!("{} couldn’t sync", field(v, "name")),
                string(v, "last_error"),
                Glyph::TriangleAlert,
                link("caldav-error", "Update settings…", cx, move |s, w, cx| {
                    s.caldav_form(old.clone(), w, cx)
                }),
            ))
        }
        let mut section = stack().gap_3().child(heading(
            "Calendar sources",
            link("caldav", "+  Connect CalDAV…", cx, |s, w, cx| {
                s.caldav_form(Value::Null, w, cx)
            }),
        ));
        if self.roomy(cx) {
            section = section.child(
                row()
                    .px_5()
                    .child(meta("Calendar").w(relative(0.38)))
                    .child(meta("Access").w(relative(0.19)))
                    .child(meta("Last sync")),
            )
        }
        let mut group = pref_group();
        for (i, v) in sources.iter().enumerate() {
            let name = field(v, "name");
            let path = format!("calendar/sources/{}", field(v, "id"));
            let caldav = v["kind"] == "caldav";
            let sync = format!("{path}/sync");
            let failed = !field(v, "last_error").is_empty();
            let delete = remove(name.into(), path.clone(), cx);
            let toggle_path = path;
            let source_enabled = v["enabled"] != false;
            let old = v.clone();
            let owner = cx.weak_entity();
            let menu = more(("calendar", i), name).dropdown_menu(move |mut menu, _, _| {
                if caldav {
                    let (owner, old) = (owner.clone(), old.clone());
                    menu = menu.item(PopupMenuItem::new("Edit CalDAV…").on_click(
                        move |_, w, cx| {
                            let _ = owner.update(cx, |s, cx| s.caldav_form(old.clone(), w, cx));
                        },
                    ));
                }
                let (owner_toggle, toggle_path) = (owner.clone(), toggle_path.clone());
                menu = menu.item(
                    PopupMenuItem::new(if source_enabled {
                        "Pause source"
                    } else {
                        "Enable source"
                    })
                    .on_click(move |_, w, cx| {
                        let _ = owner_toggle.update(cx, |s, cx| {
                            s.hub_write(
                                Method::PATCH,
                                toggle_path.clone(),
                                Some(json!({"enabled": !source_enabled})),
                                w,
                                cx,
                            )
                        });
                    }),
                );
                menu.item(delete())
            });
            let status = if v["enabled"] == false {
                pref_status("Paused", MUTED)
            } else {
                let last = field(v, "last_synced_at");
                pref_status(
                    stamp(last),
                    if failed {
                        hig::ORANGE
                    } else if last.is_empty() {
                        MUTED
                    } else {
                        GREEN
                    },
                )
            };
            let access = match v["read_only"].as_bool() {
                Some(true) => "Read-only",
                Some(false) => "Read & write",
                None if caldav => "Read-only",
                _ => "Managed by macOS",
            };
            group = group.child(
                list_row(i, 65.)
                    .child(div().w(relative(0.38)).min_w(rems(12.)).child(detail(
                        Glyph::Calendar,
                        name,
                        if caldav { "CalDAV" } else { "Apple Calendar" },
                    )))
                    .child(meta(access).w(relative(0.19)).min_w(rems(6.)))
                    .child(status.flex_1().min_w(rems(7.)))
                    .when(caldav, |r| {
                        r.child(
                            link(
                                ("sync", i),
                                if failed { "Retry sync" } else { "Sync" },
                                cx,
                                move |s, w, cx| {
                                    s.hub_write(Method::POST, sync.clone(), None, w, cx)
                                },
                            )
                            .text_color(rgb(BLUE)),
                        )
                    })
                    .child(menu),
            );
        }
        if sources.is_empty() {
            group = group.child(pref_row().child(meta("No calendar sources connected.")))
        }
        let reminders = link(
            "reminders-settings",
            "Open System Settings   ↗",
            cx,
            |_, _, cx| {
                const REMINDERS: &str =
                    "x-apple.systempreferences:com.apple.preference.security?Privacy_Reminders";
                cx.open_url(REMINDERS)
            },
        )
        .disabled(!cfg!(target_os = "macos"));
        d.child(section.child(group))
            .child(
                stack().gap_2().child(pref_header("Reminders")).child(
                    pref_group().child(
                        list_row(0, 69.)
                            .child(detail(
                                Glyph::ListChecks,
                                "Personal lists",
                                "Apple Reminders   ·   Manage access in macOS",
                            ))
                            .child(pref_button(reminders)),
                    ),
                ),
            )
            .child(
                row().justify_end().child(
                    link("open-calendar", "Open Calendar   ›", cx, |s, w, cx| {
                        s.hub_open("/calendar", w, cx)
                    })
                    .text_color(rgb(BLUE)),
                ),
            )
    }

    pub(super) fn bridge_settings(&self, cx: &Cx) -> Div {
        let data = self.hub.data("Bridge");
        let cfg = &data["config"];
        if !cfg.is_object() {
            return pref_hint("Messaging Bridge settings unavailable.", MUTED);
        }
        let enabled = cfg["enabled"] == true;
        let transport = match field(cfg, "transport") {
            "imessage" => "iMessage",
            "signal" => "Signal",
            s => s,
        };
        let health = array(data, "transports")
            .iter()
            .find(|t| t["name"] == cfg["transport"])
            .map(|t| {
                if !field(t, "detail").is_empty() {
                    string(t, "detail")
                } else {
                    string(t, "status")
                }
            })
            .unwrap_or_default();
        let mut next = cfg.clone();
        next["enabled"] = json!(!enabled);
        let availability = link(
            "bridge-toggle",
            if enabled {
                "Disable bridge…"
            } else {
                "Enable bridge…"
            },
            cx,
            move |s, _, cx| {
                s.ask(
                    "Change messaging bridge availability for this workspace?".into(),
                    Method::PUT,
                    "messaging-bridge/config".into(),
                    Some(next.clone()),
                    cx,
                )
            },
        );
        let hours = quiet_hours(cfg);
        let old = cfg.clone();
        let quiet = link("hours", hours, cx, move |s, w, cx| {
            let data = old.clone();
            s.form(
                "Quiet hours · UTC",
                "Save",
                vec![
                    item("Start · HH:MM", field(&old, "quiet_hours_start")),
                    item("End · HH:MM", field(&old, "quiet_hours_end")),
                    item(
                        "Enabled · yes or no",
                        if old["quiet_hours_enabled"] == true {
                            "yes"
                        } else {
                            "no"
                        },
                    ),
                ],
                w,
                cx,
                move |s, f, w, cx| {
                    let mut data = data.clone();
                    data["quiet_hours_enabled"] = match f["Enabled · yes or no"].as_str() {
                        "yes" => json!(true),
                        "no" => json!(false),
                        _ => return Err("Enter yes or no.".into()),
                    };
                    for (key, title) in [
                        ("quiet_hours_start", "Start · HH:MM"),
                        ("quiet_hours_end", "End · HH:MM"),
                    ] {
                        let t = f[title]
                            .parse::<jiff::civil::Time>()
                            .map_err(|_| "Use a time such as 22:00.".to_owned())?;
                        data[key] = json!(t.strftime("%H:%M").to_string())
                    }
                    s.hub_write(
                        Method::PUT,
                        "messaging-bridge/config".into(),
                        Some(data),
                        w,
                        cx,
                    );
                    Ok(())
                },
            )
        })
        .text_color(rgb(BLUE));
        let messaging = pref_group()
            .child(
                list_row(0, 68.)
                    .child(detail(Glyph::MessageSquare, transport, health))
                    .child(if enabled {
                        pref_status("Enabled", GREEN)
                    } else {
                        pref_status("Disabled", MUTED)
                    })
                    .child(
                        pref_button(link(
                            "bridge-test-alert",
                            "Send test alert",
                            cx,
                            |s, w, cx| {
                                s.hub_write(
                                    Method::POST,
                                    "messaging-bridge/test".into(),
                                    None,
                                    w,
                                    cx,
                                )
                            },
                        ))
                        .disabled(!enabled || self.saving_setting("Bridge")),
                    )
                    .child(pref_button(availability)),
            )
            .child(
                list_row(1, 68.)
                    .child(detail(Glyph::Moon, "Quiet hours", "Every night   ·   UTC"))
                    .child(quiet),
            );
        let old = cfg.clone();
        let add = link("bridge-config", "+  Add sender…", cx, move |s, w, cx| {
            let data = old.clone();
            s.form(
                "Allowed senders",
                "Save",
                vec![area(
                    "Senders · one per line",
                    lines(&old, "allowlisted_senders").join("\n"),
                )],
                w,
                cx,
                move |s, f, w, cx| {
                    let mut data = data.clone();
                    data["allowlisted_senders"] = json!(parts(&f["Senders · one per line"]));
                    s.hub_write(
                        Method::PUT,
                        "messaging-bridge/config".into(),
                        Some(data),
                        w,
                        cx,
                    );
                    Ok(())
                },
            )
        });
        let senders = lines(cfg, "allowlisted_senders");
        let mut group = pref_group();
        let mut shown = 0;
        for (i, sender) in senders.iter().enumerate() {
            if !self.matches_setting(sender, cx) {
                continue;
            }
            let address = sender.clone();
            let initial = sender
                .chars()
                .next()
                .unwrap_or('?')
                .to_uppercase()
                .to_string();
            let (bg, fg) = [
                (hig::SELECTED, BLUE),
                (hig::POSITIVE, GREEN),
                (hig::CAUTION, hig::ORANGE),
            ][i % 3];
            group = group.child(
                list_row(shown, 63.)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(36.))
                            .rounded_full()
                            .bg(rgb(bg))
                            .text_color(rgb(fg))
                            .child(initial),
                    )
                    .child(label(sender.clone()).flex_1().min_w(rems(8.)))
                    .child(meta(transport.to_owned()).w(relative(0.24)))
                    .child(
                        link(("sender", i), "Remove…", cx, move |s, _, cx| {
                            let mut next = s.hub.data("Bridge")["config"].clone();
                            if !next.is_object() || s.saving_setting("Bridge") {
                                return;
                            }
                            let mut remaining = lines(&next, "allowlisted_senders");
                            remaining.retain(|v| v != &address);
                            next["allowlisted_senders"] = json!(remaining);
                            s.ask(
                                format!("Remove {address} from allowed senders?"),
                                Method::PUT,
                                "messaging-bridge/config".into(),
                                Some(next),
                                cx,
                            )
                        })
                        .text_color(rgb(RED)),
                    ),
            );
            shown += 1;
        }
        if shown == 0 {
            group = group.child(pref_row().child(meta("No matching senders.")))
        }
        pref_body().child(stack().gap_2().child(pref_header("Messaging")).child(messaging))
            .child(stack().gap_3().child(heading("Allowed senders",add)).child(self.pref_filter(cx)).child(group))
            .child(row().child(hig::icon(Glyph::Shield,MUTED,16.)).child(meta("Removing a sender stops new messages from that address from entering Vesper.")))
    }
}

#[cfg(test)]
#[test]
fn bridge_hours_display_the_server_schedule() {
    assert_eq!(
        quiet_hours(
            &json!({"quiet_hours_enabled":true,"quiet_hours_start":"22:00","quiet_hours_end":"07:00"})
        ),
        "10:00 PM – 7:00 AM"
    );
    assert_eq!(quiet_hours(&json!({"quiet_hours_enabled":false})), "Off");
}
