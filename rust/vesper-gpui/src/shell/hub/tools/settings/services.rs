use super::*;

// PUT replaces the mailbox preferences. Carry over hidden fields, never a saved secret.
fn mailbox(a: &Value) -> Value {
    let mut data = json!({"enabled":a["enabled"]==true,"dry_run":a["dry_run"]!=false});
    for k in [
        "email",
        "imap_host",
        "triage_policy",
        "imap_port",
        "carddav_url",
        "default_folder",
        "allowed_folders",
        "pinned_model",
        "poll_interval_seconds",
    ] {
        if !a[k].is_null() {
            data[k] = a[k].clone()
        }
    }
    data
}

impl Workspace {
    pub(super) fn runner_settings(&self, page: &str, cx: &Cx) -> Div {
        let v = self.hub.data("Runner");
        if !v.is_object() && page == "runners" {
            return card().child(muted(if self.hub.pending.contains_key("Runner") {
                "Loading runner settings…"
            } else {
                "Runner settings unavailable. Refresh to retry."
            }));
        }
        let mut d = stack().gap_3().child(
            card()
                .child(row().child(label("Runner capacity").flex_1()).child(status(
                    if v["online"] == true {
                        "online"
                    } else {
                        "offline"
                    },
                )))
                .child(muted(format!(
                    "{} slots   ·   {} busy   ·   {} queued",
                    n(v, "slots"),
                    n(v, "busy"),
                    n(v, "queued")
                ))),
        );
        if page == "workspace" {
            let workspace = self.workspace_settings(cx);
            return if v.is_object() {
                workspace.child(d)
            } else {
                workspace
            };
        }
        let busy = self.saving_setting("Runner");
        if page == "runners" && v.is_object() {
            let host = v["host_folder_workspaces"] == true;
            let question = if host {
                "Keep new checkouts on temporary run disks?"
            } else {
                "Keep new checkouts in the runner’s host folder?"
            };
            let toggle = link(
                "host-folders",
                if host { "✓  On" } else { "Off" },
                cx,
                move |s, _, cx| {
                    s.ask(
                        question.into(),
                        Method::PUT,
                        "runner/settings".into(),
                        Some(json!({"host_folder_workspaces": !host})),
                        cx,
                    );
                },
            )
            .accessibility_label("Host-folder workspaces")
            .disabled(busy);
            let info = setting(
                "Host-folder workspaces",
                "Keep checkouts in the runner’s host folder when available. Changes apply to new runs.",
            );
            d = d
                .child(self.routing_card(cx))
                .child(card().child(row().child(info).child(toggle)));
        }
        for r in array(v, "runners") {
            let max = n(r, "max_concurrent");
            let slots = r["slot_limit"].as_i64().unwrap_or(max).min(max);
            let heartbeat = field(r, "heartbeat_at")
                .parse::<jiff::Timestamp>()
                .map(|ts| {
                    ts.to_zoned(jiff::tz::TimeZone::system())
                        .strftime("%-I:%M:%S %p")
                        .to_string()
                })
                .unwrap_or_else(|_| "unavailable".to_owned());
            let mut node = card()
                .child(
                    row()
                        .flex_wrap()
                        .child(label(string(r, "id")))
                        .child(chip(string(r, "backend"), BLUE))
                        .child(muted(string(r, "version"))),
                )
                .child(muted(format!(
                    "{} / {slots} running  ·  {max} maximum  ·  Heartbeat {heartbeat}",
                    n(r, "running")
                )));
            if let Some(dir) = r["host_workspaces_dir"].as_str() {
                node = node.child(muted(dir.to_owned()))
            }
            d = d.child(node);
        }
        if page == "runners" {
            d = d.child(
                link("slots", "Set slot limit…", cx, |s, w, cx| {
                    s.form(
                        "Slot limit for all runners",
                        "Apply to all runners",
                        vec![item("Limit · 1–32 or blank for automatic", "")],
                        w,
                        cx,
                        |s, f, w, cx| {
                            let t = &f["Limit · 1–32 or blank for automatic"];
                            let limit = if t.is_empty() {
                                None
                            } else {
                                Some(number(t, 1, 32)?)
                            };
                            s.hub_write(
                                Method::PUT,
                                "runner/slot-limit".into(),
                                Some(json!({"limit":limit})),
                                w,
                                cx,
                            );
                            Ok(())
                        },
                    )
                })
                .disabled(busy),
            )
        } else if self.desktop.embedded {
            d = d
                .child(setting(
                    "Local server",
                    "Vesper starts and stops the server with this app.",
                ))
                .child(link("logs", "Open logs", cx, |_, _, cx| {
                    crate::shell::host::send("logs", cx)
                }))
                .child(link("restart", "Restart local server", cx, |_, _, cx| {
                    crate::shell::host::restart(cx)
                }));
        } else {
            d = d.child(setting(
                "Server ownership",
                "This connection uses a separately managed server.",
            ));
        }
        d
    }
    pub(super) fn service_settings(&self, page: &str, cx: &Cx) -> Div {
        match page {
            "mail" => {
                let data = self.hub.data("Mail account");
                let a = data["account"].clone();
                let mut d = card()
                    .child(setting("Mailbox", string(&a, "email")))
                    .child(muted(format!(
                        "{} pending   ·   {} contacts",
                        n(&a, "pending_triage_count"),
                        n(&a, "contacts_count")
                    )));
                if a.is_object() {
                    d = d.child(
                        row()
                            .child(status(if a["enabled"] == true {
                                "enabled"
                            } else {
                                "paused"
                            }))
                            .child(status(if a["dry_run"] == true {
                                "dry run"
                            } else {
                                "live"
                            }))
                            .child(link("mail-test", "Test connection", cx, |s, w, cx| {
                                s.hub_write(Method::POST, "mail/account/test".into(), None, w, cx)
                            })),
                    )
                }
                if a.is_object() {
                    let mut toggles = row().flex_wrap();
                    for (key, title) in [
                        (
                            "enabled",
                            if a["enabled"] == true {
                                "Pause Mail Butler"
                            } else {
                                "Enable Mail Butler"
                            },
                        ),
                        (
                            "dry_run",
                            if a["dry_run"] == false {
                                "Switch to dry run"
                            } else {
                                "Apply live triage actions"
                            },
                        ),
                    ] {
                        let mut data = mailbox(&a);
                        data[key] = json!(data[key] != true);
                        let email = string(&a, "email");
                        toggles =
                            toggles.child(link(key, format!("{title}…"), cx, move |s, _, cx| {
                                s.ask(
                                    format!("{title} for {email}?"),
                                    Method::PUT,
                                    "mail/account".into(),
                                    Some(data.clone()),
                                    cx,
                                )
                            }))
                    }
                    d = d.child(toggles)
                }
                d = d.child(
                    link("mail-setup", "Configure mailbox…", cx, move |s, w, cx| {
                        let old = a.clone();
                        s.form(
                            "Mail Butler",
                            "Save",
                            vec![
                                item("Email", field(&a, "email")),
                                Field("App password", String::new(), 0),
                                item("IMAP host", field(&a, "imap_host")),
                                area("Triage policy", field(&a, "triage_policy")),
                            ],
                            w,
                            cx,
                            move |s, f, w, cx| {
                                let mut data = mailbox(&old);
                                data["email"] = json!(required(&f["Email"])?);
                                data["imap_host"] = json!(f["IMAP host"]);
                                data["triage_policy"] = json!(f["Triage policy"]);
                                if !f["App password"].is_empty() {
                                    data["password"] = json!(f["App password"])
                                }
                                s.hub_write(Method::PUT, "mail/account".into(), Some(data), w, cx);
                                Ok(())
                            },
                        )
                    })
                    .disabled(data.is_null()),
                );
                if data["configured"] == true {
                    d = d.child(link("triage", "Review triage", cx, |s, w, cx| {
                        s.hub_open("/mail", w, cx)
                    }))
                }
                d
            }
            "calendar" => {
                let mut d = stack().gap_2().child(
                    row()
                        .child(link("calendar", "Open calendar", cx, |s, w, cx| {
                            s.hub_open("/calendar", w, cx)
                        }))
                        .child(link("caldav", "+ CalDAV", cx, |s, w, cx| {
                            s.form(
                                "Connect CalDAV",
                                "Connect",
                                vec![
                                    item("Name", ""),
                                    item("CalDAV URL", ""),
                                    item("Username", ""),
                                    Field("Password", String::new(), 0),
                                ],
                                w,
                                cx,
                                |s, f, w, cx| {
                                    let data = json!({
                                        "kind":"caldav",
                                        "name":required(&f["Name"])?,
                                        "caldav_url":required(&f["CalDAV URL"])?,
                                        "username":f["Username"],
                                        "password":f["Password"],
                                        "color":"#548bff",
                                        "enabled":true
                                    });
                                    s.hub_write(
                                        Method::POST,
                                        "calendar/sources".into(),
                                        Some(data),
                                        w,
                                        cx,
                                    );
                                    Ok(())
                                },
                            )
                        })),
                );
                for (i, v) in self.hub.rows("Calendars", "sources").iter().enumerate() {
                    let path = format!("calendar/sources/{}", field(v, "id"));
                    let sync = format!("{path}/sync");
                    d = d.child(
                        card()
                            .child(
                                row()
                                    .child(setting(field(v, "name"), string(v, "kind")))
                                    .when(v["kind"] == "caldav", |r| {
                                        r.child(link(("sync", i), "Sync", cx, move |s, w, cx| {
                                            s.hub_write(Method::POST, sync.clone(), None, w, cx)
                                        }))
                                    })
                                    .child(remove_button(i, path, string(v, "name"), cx)),
                            )
                            .child(muted(string(v, "last_synced_at"))),
                    )
                }
                d
            }
            "messaging-bridge" => {
                let cfg = self.hub.data("Bridge")["config"].clone();
                let mut d = card().child(setting("Transport", string(&cfg, "transport")));
                if !cfg.is_object() {
                    return d;
                }
                let enabled = cfg["enabled"] == true;
                let mut next = cfg.clone();
                next["enabled"] = json!(!enabled);
                d = d
                    .child(muted(lines(&cfg, "allowlisted_senders").join(", ")))
                    .child(link(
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
                    ));
                d.child(link(
                    "bridge-config",
                    "Edit allowed senders…",
                    cx,
                    move |s, w, cx| {
                        let data = cfg.clone();
                        s.form(
                            "Allowed senders",
                            "Save",
                            vec![area(
                                "Senders · one per line",
                                lines(&cfg, "allowlisted_senders").join("\n"),
                            )],
                            w,
                            cx,
                            move |s, f, w, cx| {
                                let mut v = data.clone();
                                v["allowlisted_senders"] =
                                    json!(parts(&f["Senders · one per line"]));
                                s.hub_write(
                                    Method::PUT,
                                    "messaging-bridge/config".into(),
                                    Some(v),
                                    w,
                                    cx,
                                );
                                Ok(())
                            },
                        )
                    },
                ))
            }
            _ => {
                let v = self.hub.data("Devices");
                let mut d =
                    stack()
                        .gap_3()
                        .child(card().child(label(string(v, "host_name"))).child(muted(
                            if v["enabled"] == true {
                                "Companion enabled"
                            } else {
                                "Companion disabled"
                            },
                        )));
                if self.desktop.embedded {
                    d = d.child(link(
                        "pair",
                        "Manage access and pair iPhone…",
                        cx,
                        |_, _, cx| crate::shell::host::send("companion", cx),
                    ));
                }
                for (i, device) in array(v, "devices").iter().enumerate() {
                    d = d.child(
                        card().child(
                            row()
                                .child(setting(
                                    field(device, "name"),
                                    string(device, "last_used_at"),
                                ))
                                .child(remove_button(
                                    i,
                                    format!("companion/devices/{}", field(device, "id")),
                                    string(device, "name"),
                                    cx,
                                )),
                        ),
                    )
                }
                d
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mailbox_edits_keep_scope_without_copying_credentials_or_read_only_fields() {
        let a = json!({"email":"person@example.org","enabled":true,"allowed_folders":["INBOX"],"password":"ignored","pending_triage_count":5});
        assert_eq!(
            mailbox(&a),
            json!({"email":"person@example.org","enabled":true,"dry_run":true,"allowed_folders":["INBOX"]})
        );
        assert_eq!(
            mailbox(&Value::Null),
            json!({"enabled":false,"dry_run":true})
        );
    }
}
