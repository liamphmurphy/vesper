use super::*;

fn slots(r: &Value) -> i64 {
    let max = n(r, "max_concurrent");
    r["slot_limit"].as_i64().unwrap_or(max).min(max)
}

fn last_report(value: &str) -> String {
    let Ok(ts) = value.parse::<jiff::Timestamp>() else {
        return "Unavailable".into();
    };
    let age = jiff::Timestamp::now().as_second() - ts.as_second();
    if (0..60).contains(&age) {
        format!("{age}s ago")
    } else {
        ts.to_zoned(jiff::tz::TimeZone::system())
            .strftime("%b %-d, %-I:%M %p")
            .to_string()
    }
}
impl Workspace {
    fn runner_environment(&self, v: &Value, cx: &Cx) -> Div {
        let snapshots = self.hub.rows("Runner environments", "snapshots");
        let storage = self.hub.rows("Runner storage", "runners");
        let mut body = pref_body().child(pref_header("Environment & cache").child(link(
            "refresh-environment",
            "Refresh",
            cx,
            Self::refresh_hub,
        )));
        if ["Runner environments", "Runner storage"]
            .iter()
            .any(|k| self.hub.pending.contains_key(k))
        {
            return body.child(meta("Checking live runners…"));
        }
        if array(v, "runners").is_empty() {
            return body.child(meta("No online runners reported."));
        }
        for r in array(v, "runners") {
            let id = field(r, "id");
            let snapshot = snapshots.iter().find(|s| s["runner_id"] == id);
            let storage = storage
                .iter()
                .find(|s| s["id"] == id)
                .map(|s| &s["storage"]);
            let mut panel = pref_group().child(
                pref_row()
                    .child(hig::icon(Glyph::Monitor, MUTED, 18.))
                    .child(setting(
                        id,
                        format!(
                            "{} · {} · {} maximum slots",
                            field(r, "backend"),
                            field(r, "version"),
                            n(r, "max_concurrent")
                        ),
                    )),
            );
            let details = if let Some(s) = snapshot {
                let report = &s["report"];
                let (state, color) = match field(report, "status") {
                    "ready" => ("Ready", GREEN),
                    "failed" => ("Failed", GOLD),
                    _ => ("Unconfigured", MUTED),
                };
                pref_row()
                    .child(setting(
                        "Environment",
                        format!(
                            "{} tools · {} caches · {}",
                            array(report, "tools").len(),
                            array(report, "caches").len(),
                            last_report(field(s, "recorded_at"))
                        ),
                    ))
                    .child(pref_status(state, color))
            } else {
                pref_row().child(setting("Environment", "No recent report available."))
            };
            panel = panel.child(rule()).child(details).child(rule());
            let usage = storage
                .and_then(|s| s["total_physical_bytes"].as_u64())
                .map_or_else(
                    || "No storage report available.".to_owned(),
                    |n| format!("{:.1} GB on disk", n as f64 / 1e9),
                );
            body = body.child(
                panel.child(pref_row().child(setting("Runner storage", usage)).when(
                    storage.is_some_and(|s| s["runs_over_budget"] == true),
                    |r| r.child(pref_status("Over budget", GOLD)),
                )),
            )
        }
        body
    }
    pub(super) fn runner_settings(&self, page: &str, cx: &Cx) -> Div {
        let v = self.hub.data("Runner");
        let mut d = pref_body();
        if page == "runners" {
            d = d.child(self.pref_tabs(&["Overview", "Host folders", "Environment & cache"], cx));
            if let Some(id) = self
                .hub
                .tools
                .prefs
                .target
                .as_ref()
                .and_then(|t| t.runner_run_id.as_deref())
            {
                let back = link(
                    "live-environment",
                    "‹ Live environments",
                    cx,
                    |s, w, cx| s.settings_page("runners", w, cx),
                );
                let section = pref_body()
                    .child(back)
                    .child(pref_header("Recorded environment"));
                let snapshot = self
                    .hub
                    .rows("Run snapshot", "snapshots")
                    .iter()
                    .find(|v| v["run_id"] == id);
                let item = if self.hub.pending.contains_key("Run snapshot") {
                    meta("Loading recorded environment…")
                } else if let Some(s) = snapshot {
                    let report = &s["report"];
                    pref_group().child(
                        pref_row()
                            .child(setting(
                                field(s, "runner_id"),
                                format!(
                                    "{} · {} tools · {} caches · {}",
                                    field(s, "backend"),
                                    array(report, "tools").len(),
                                    array(report, "caches").len(),
                                    last_report(field(s, "recorded_at"))
                                ),
                            ))
                            .child(meta(string(report, "status"))),
                    )
                } else {
                    meta("No recorded environment is available for this run.")
                };
                return d.child(section.child(meta(format!("Run {id}"))).child(item));
            }
            if !v.is_object() {
                return d.child(meta(if self.hub.pending.contains_key("Runner") {
                    "Loading runner settings…"
                } else {
                    "Runner settings unavailable. Refresh to retry."
                }));
            }
            let busy = self.saving_setting("Runner");
            if self.pref_tab() == 1 {
                let host = v["host_folder_workspaces"] == true;
                let toggle = pref_switch("host-folders", "Host-folder workspaces", host)
                    .disabled(busy)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.ask(
                            if host {
                                "Keep new checkouts on temporary run disks?"
                            } else {
                                "Keep new checkouts in the runner’s host folder?"
                            }
                            .into(),
                            Method::PUT,
                            "runner/settings".into(),
                            Some(json!({"host_folder_workspaces":!host})),
                            cx,
                        )
                    }));
                let mut group=pref_group().child(pref_row().child(setting("Host-folder workspaces","Keep checkouts in the runner’s host folder when available. Changes apply to new runs.")).child(toggle));
                for r in array(v, "runners") {
                    group = group.child(rule()).child(
                        pref_row().child(setting(
                            field(r, "id"),
                            r["host_workspaces_dir"]
                                .as_str()
                                .unwrap_or("No host folder reported")
                                .to_owned(),
                        )),
                    )
                }
                return d.child(group);
            }
            if self.pref_tab() == 2 {
                return d.child(self.runner_environment(v, cx));
            }
            let action = link("slots", "Set slot limit…", cx, |s, w, cx| {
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
            .disabled(busy);
            d = d.child(pref_header("Runner capacity").child(action.text_color(rgb(BLUE))));
        } else {
            d = d.child(pref_header("Runner capacity")).child(meta(format!(
                "{} slots · {} busy · {} queued",
                n(v, "slots"),
                n(v, "busy"),
                n(v, "queued")
            )))
        }
        let wide = self.roomy(cx);
        let mut list = pref_group();
        if array(v, "runners").is_empty() {
            list = list.child(pref_row().child(pref_status(
                if v["starting"] == true {
                    "Runner starting…"
                } else {
                    "No online runners reported"
                },
                GOLD,
            )))
        } else if wide {
            d = d.child(
                row()
                    .px_5()
                    .gap_3()
                    .child(meta("Runner").flex_1())
                    .child(meta("Health").w(rems(10.)))
                    .child(meta("Busy slots").w(rems(13.)))
                    .child(meta("Last report").w(rems(10.))),
            )
        }
        for (i, r) in array(v, "runners").iter().enumerate() {
            let capacity = slots(r);
            let used = n(r, "running");
            let online = r["online"] != false;
            let health = if online {
                pref_status("Online", GREEN)
            } else {
                pref_status("Offline", GOLD)
            };
            let mut load = row().child(label(if online {
                format!("{used} / {capacity}")
            } else {
                "—".into()
            }));
            if online && capacity <= 10 {
                load = load.child(row().gap(px(4.)).children((0..capacity).map(|j| {
                    div().size(px(12.)).rounded(px(3.)).bg(rgb(if j < used {
                        BLUE
                    } else {
                        BORDER
                    }))
                })))
            }
            let backend = match field(r, "backend") {
                "microvm" => "MicroVM",
                k => k,
            };
            let report = last_report(field(r, "heartbeat_at"));
            list = list.when(i > 0, |p| p.child(rule())).child(
                pref_row()
                    .min_h(px(60.))
                    .child(hig::icon(Glyph::Monitor, MUTED, 18.))
                    .child(setting(field(r, "id"), backend.to_owned()))
                    .child(health.when(wide, |h| h.w(rems(10.))))
                    .child(load.when(wide, |l| l.w(rems(13.))))
                    .child(meta(report).when(wide, |m| m.w(rems(10.)))),
            );
        }
        d = d.child(list);
        if page == "runners" {
            return d.child(self.routing_card(cx));
        }
        if self.desktop.embedded {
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
}

#[cfg(test)]
#[test]
fn capacity_respects_physical_and_configured_limits() {
    assert_eq!(slots(&json!({"max_concurrent":8,"slot_limit":6})), 6);
    assert_eq!(slots(&json!({"max_concurrent":2,"slot_limit":6})), 2);
    assert_eq!(slots(&json!({"max_concurrent":2,"slot_limit":null})), 2);
}
