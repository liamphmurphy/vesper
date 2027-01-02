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
    fn runner_placement(&self, cx: &Cx) -> Div {
        let data = self.hub.data("Placement");
        let mut body = pref_body().child(pref_header("Placement").child(link(
            "refresh-placement",
            "Refresh",
            cx,
            Self::refresh_hub,
        )));
        if !data["nodes"].is_array() {
            return body.child(meta(if self.hub.pending.contains_key("Placement") {
                "Loading runners…"
            } else {
                "Runner settings unavailable. Refresh to try again."
            }));
        }
        body = body.child(meta(
            "Only eligible runners can be selected. Host access needs separate approval.",
        ));
        let mut defaults = pref_group();
        for (idx, (key, title)) in [
            ("chat", "Interactive chats"),
            ("wisp", "Background Tasks"),
            ("workflow", "Workflows and schedules"),
            ("trigger", "Event triggers"),
            ("coding", "Coding agents"),
        ]
        .into_iter()
        .enumerate()
        {
            let p = &data["defaults"][key];
            let previous = p.clone();
            let edit = link(
                format!("placement-{key}"),
                "Edit…",
                cx,
                move |s, w, cx| {
                    let sheet = Sheet::new(
                        title,
                        "Separate targets with commas. Prefer allows fallback. Require waits for any listed target.",
                    );
                    let sheet = placement::controls(sheet, &previous, None, w, cx).action(
                        "Save",
                        move |s, fields, w, cx| {
                            let policy = placement::policy(&fields[0], &fields[1], false)?;
                            let body = json!({"workload":key,"placement":policy});
                            s.sheet_request(
                                Method::PUT,
                                "/api/v1/runner-nodes".into(),
                                Some(body),
                                w,
                                cx,
                                |s, _, w, cx| {
                                    s.close_sheet(cx);
                                    s.refresh_hub(w, cx);
                                },
                            );
                            Ok(())
                        },
                    );
                    s.show_sheet(sheet, w, cx);
                },
            );
            let edit = edit.debug_selector(move || format!("edit-{key}-placement"));
            defaults = defaults.when(idx > 0, |g| g.child(rule())).child(
                pref_row()
                    .child(setting(title, placement::summary(p)))
                    .child(edit),
            );
        }
        body = body.child(defaults).child(pref_header("Runner labels"));
        let mut group = pref_group();
        for (i, node) in array(data, "nodes").iter().enumerate() {
            let id = string(node, "id");
            let labels = placement::list(&node["user_labels"]);
            let name = string(node, "name");
            let connected = node["connected"] == true;
            let state = field(node, "state");
            let status = match (connected, state) {
                (true, "draining") => "Connected · Draining",
                (true, "cordoned") => "Connected · Cordoned",
                (true, _) => "Connected",
                (false, "draining") => "Offline · Draining",
                (false, "cordoned") => "Offline · Cordoned",
                (false, _) => "Offline",
            };
            let facts = placement::runner(node);
            let backends = placement::list(&node["backends"]);
            let edit = link(
                ("runner-labels", i),
                "Edit labels…",
                cx,
                move |s, w, cx| {
                    let encoded = url::form_urlencoded::byte_serialize(id.as_bytes())
                        .collect::<String>()
                        .replace('+', "%20");
                    let path = format!("/api/v1/runner-nodes/{encoded}");
                    let sheet = Sheet::new(
                        "Runner labels",
                        "Separate labels with commas. OS and hardware facts update automatically.",
                    )
                    .line("Labels", labels.clone(), w, cx)
                    .action("Save", move |s, fields, w, cx| {
                        let tags: Vec<_> = fields[0]
                            .split(',')
                            .map(str::trim)
                            .filter(|v| !v.is_empty())
                            .collect();
                        let body = json!({"labels":tags});
                        s.sheet_request(
                            Method::PATCH,
                            path.clone(),
                            Some(body),
                            w,
                            cx,
                            |s, _, w, cx| {
                                s.close_sheet(cx);
                                s.refresh_hub(w, cx);
                            },
                        );
                        Ok(())
                    });
                    s.show_sheet(sheet, w, cx);
                },
            );
            group = group.when(i > 0, |g| g.child(rule())).child(
                pref_row()
                    .child(setting(&name, format!("{status} · {facts} · {backends}")))
                    .child(edit),
            );
        }
        body.child(group)
    }

    fn runner_environment(&self, v: &Value, cx: &Cx) -> Div {
        let snapshots = self.hub.rows("Runner environments", "snapshots");
        let storage = self.hub.rows("Runner storage", "runners");
        let vm_deps = self.hub.data("VM deps");
        let test_envs = self.hub.rows("Test environments", "environments");
        let busy = self.hub.busy;
        let mut body = pref_body().child(
            pref_header("Environment & cache").child(
                row()
                    .gap_2()
                    .child(
                        hig::danger_action("prune-idle-vm-disks", "Prune idle VM disks…")
                            .disabled(busy)
                            .debug_selector(|| "runner-prune-disks".into())
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.ask(
                                    "Prune idle VM disks? Stopped microVM disks will be recreated on next run.".into(),
                                    Method::POST,
                                    "runner/storage/prune".into(),
                                    Some(json!({"target": "idle_vm_disks"})),
                                    cx,
                                )
                            })),
                    )
                    .child(link(
                        "refresh-environment",
                        "Refresh",
                        cx,
                        Self::refresh_hub,
                    )),
            ),
        );
        if ["Runner environments", "Runner storage"]
            .iter()
            .any(|k| self.hub.pending.contains_key(k))
        {
            return body.child(meta("Checking live runners…"));
        }

        if vm_deps.is_object() {
            let channel = field(vm_deps, "nixpkgs_channel");
            let short_rev = field(vm_deps, "short_rev");
            let flake_ref = field(vm_deps, "flake_ref");
            let auto_update = vm_deps["auto_update"] == true;
            let cadence = vm_deps["refresh_interval_days"].as_i64().unwrap_or(14);
            let prev_short = field(vm_deps, "previous_short_rev");
            let mut pin_actions = row().flex_wrap().gap_2().child(
                pref_button(link("nix-check-now", "Check now", cx, |s, w, cx| {
                    s.hub_write(Method::POST, "vm-deps/pin/refresh".into(), None, w, cx)
                }))
                .disabled(busy)
                .debug_selector(|| "runner-nix-refresh".into()),
            );
            if !prev_short.is_empty() {
                let prev_label = prev_short.to_owned();
                pin_actions = pin_actions.child(
                    hig::danger_action("nix-rollback", format!("Roll back ({prev_short})…"))
                        .disabled(busy)
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.ask(
                                format!("Roll back nixpkgs pin to {prev_label}?"),
                                Method::POST,
                                "vm-deps/pin/rollback".into(),
                                None,
                                cx,
                            )
                        })),
                );
            }
            let cur_channel = channel.to_owned();
            let cur_rev = string(vm_deps, "nixpkgs_rev");
            pin_actions = pin_actions.child(
                pref_button(link(
                    "nix-manual-pin",
                    "Manual pin…",
                    cx,
                    move |s, w, cx| {
                        s.form(
                            "Manual nixpkgs pin",
                            "Save pin",
                            vec![
                                item("Channel", cur_channel.clone()),
                                item("Commit SHA", cur_rev.clone()),
                            ],
                            w,
                            cx,
                            |s, f, w, cx| {
                                let rev = required(&f["Commit SHA"])?;
                                if rev.len() < 7 {
                                    return Err("Enter at least 7 hex characters.".into());
                                }
                                s.hub_write(
                                    Method::PATCH,
                                    "vm-deps/config".into(),
                                    Some(json!({
                                        "nixpkgs_channel": f["Channel"].trim(),
                                        "nixpkgs_rev": rev,
                                        "auto_update": false,
                                    })),
                                    w,
                                    cx,
                                );
                                Ok(())
                            },
                        )
                    },
                ))
                .disabled(busy),
            );

            let cadence_picker = models::picker(
                "nix-cadence".into(),
                "Update cadence".into(),
                &cadence.to_string(),
                vec![
                    ("7".into(), "Weekly (7d)".into()),
                    ("14".into(), "Bi-weekly (14d)".into()),
                    ("30".into(), "Monthly (30d)".into()),
                ],
                busy || !auto_update,
                cx,
                |s, raw, w, cx| {
                    if let Ok(days) = raw.parse::<i64>() {
                        s.hub_write(
                            Method::PATCH,
                            "vm-deps/config".into(),
                            Some(json!({"refresh_interval_days": days})),
                            w,
                            cx,
                        );
                    }
                },
            );

            let mut prune_bar = row().flex_wrap().gap_2();
            for (kind, title) in [
                ("nix", "Nix store"),
                ("crates", "Cargo crates"),
                ("build", "Rust build"),
                ("git", "Git mirrors"),
                ("oci", "OCI images"),
                ("gomod", "Go & npm"),
                ("all", "All caches"),
            ] {
                prune_bar = prune_bar.child(
                    hig::danger_action(
                        SharedString::from(format!("prune-cache-{kind}")),
                        format!("Prune {title}…"),
                    )
                    .disabled(busy)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.ask(
                            format!("Prune {title} cache? Packages will re-download on next use."),
                            Method::POST,
                            "vm-deps/cache/prune".into(),
                            Some(json!({"kind": kind})),
                            cx,
                        )
                    })),
                );
            }

            let nix_card = pref_group()
                .child(
                    pref_row()
                        .child(setting(
                            &format!(
                                "Shared Nix cache · {channel}{}",
                                if short_rev.is_empty() {
                                    String::new()
                                } else {
                                    format!(" ({short_rev})")
                                }
                            ),
                            flake_ref.to_owned(),
                        ))
                        .child(pin_actions),
                )
                .child(rule())
                .child(
                    pref_row()
                        .child(setting(
                            "Auto-update from Hydra",
                            "Automatically refresh the nixpkgs pin on schedule.",
                        ))
                        .child(cadence_picker)
                        .child(
                            pref_switch("nix-auto-update", "Auto-update from Hydra", auto_update)
                                .disabled(busy)
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.hub_write(
                                        Method::PATCH,
                                        "vm-deps/config".into(),
                                        Some(json!({"auto_update": !auto_update})),
                                        w,
                                        cx,
                                    )
                                })),
                        ),
                )
                .child(rule())
                .child(pref_row().child(prune_bar));

            let toolbox = lines(vm_deps, "approved_toolbox");
            let mut toolbox_chips = row().flex_wrap().gap_2();
            for (i, pkg) in toolbox.iter().enumerate() {
                let pkg_rm = pkg.clone();
                toolbox_chips = toolbox_chips.child(
                    pref_button(link(
                        ("toolbox-rm", i),
                        format!("{pkg}  ×"),
                        cx,
                        move |s, _, cx| {
                            s.ask(
                                format!("Remove {pkg_rm} from the workspace approved toolbox?"),
                                Method::DELETE,
                                format!("vm-deps/toolbox/{pkg_rm}"),
                                None,
                                cx,
                            )
                        },
                    ))
                    .disabled(busy),
                );
            }
            let toolbox_card = pref_group()
                .child(
                    pref_row()
                        .child(setting(
                            "Workspace approved toolbox",
                            "Pinned nixpkgs packages available zero-prompt across coding personas.",
                        ))
                        .child(
                            pref_button(link(
                                "toolbox-add",
                                "+ Add & pre-warm…",
                                cx,
                                |s, w, cx| {
                                    s.form(
                                        "Add toolbox package",
                                        "Add & pre-warm",
                                        vec![item("nixpkgs attribute (e.g. jq, ffmpeg)", "")],
                                        w,
                                        cx,
                                        |s, f, w, cx| {
                                            let pkg = required(
                                                &f["nixpkgs attribute (e.g. jq, ffmpeg)"],
                                            )?;
                                            s.hub_write(
                                                Method::POST,
                                                "vm-deps/toolbox".into(),
                                                Some(json!({"package": pkg, "prewarm": true})),
                                                w,
                                                cx,
                                            );
                                            Ok(())
                                        },
                                    )
                                },
                            ))
                            .disabled(busy)
                            .debug_selector(|| "runner-toolbox-add".into()),
                        ),
                )
                .child(rule())
                .child(pref_row().child(if toolbox.is_empty() {
                    meta("No workspace-wide packages yet.").into_any_element()
                } else {
                    toolbox_chips.into_any_element()
                }));

            body = body.child(nix_card).child(toolbox_card);
        }

        // Repository Test Environments
        let mut envs_card = pref_group().child(
            pref_row()
                .child(setting(
                    "Repository test environments",
                    "Per-repository Nix packages and test recipes cached for microVM runs.",
                ))
                .child(
                    pref_button(link("add-test-env", "+ Add recipe…", cx, |s, w, cx| {
                        s.form(
                            "Add test environment recipe",
                            "Save",
                            vec![
                                item("Repository URL or owner/name", ""),
                                area("Recipe JSON", "{}"),
                            ],
                            w,
                            cx,
                            |s, f, w, cx| {
                                let repo = required(&f["Repository URL or owner/name"])?;
                                let recipe: Value = serde_json::from_str(&f["Recipe JSON"])
                                    .map_err(|_| "Enter valid JSON for recipe.".to_owned())?;
                                s.hub_write(
                                    Method::PUT,
                                    "runner/test-environments".into(),
                                    Some(json!({"repo": repo, "recipe": recipe})),
                                    w,
                                    cx,
                                );
                                Ok(())
                            },
                        )
                    }))
                    .disabled(busy),
                ),
        );
        for (i, env) in test_envs.iter().enumerate() {
            let repo = string(env, "repo");
            let recipe_json =
                serde_json::to_string_pretty(&env["recipe"]).unwrap_or_else(|_| "{}".into());
            let edit_repo = repo.clone();
            let del_repo = repo.clone();
            envs_card = envs_card.child(rule()).child(
                pref_row()
                    .child(setting(&repo, "Saved test environment recipe"))
                    .child(
                        row()
                            .gap_2()
                            .child(pref_button(link(
                                ("edit-test-env", i),
                                "Edit…",
                                cx,
                                move |s, w, cx| {
                                    let r = edit_repo.clone();
                                    s.form(
                                        format!("Edit recipe · {r}"),
                                        "Save",
                                        vec![area("Recipe JSON", recipe_json.clone())],
                                        w,
                                        cx,
                                        move |s, f, w, cx| {
                                            let recipe: Value =
                                                serde_json::from_str(&f["Recipe JSON"]).map_err(
                                                    |_| "Enter valid JSON for recipe.".to_owned(),
                                                )?;
                                            s.hub_write(
                                                Method::PUT,
                                                "runner/test-environments".into(),
                                                Some(json!({"repo": r, "recipe": recipe})),
                                                w,
                                                cx,
                                            );
                                            Ok(())
                                        },
                                    )
                                },
                            )))
                            .child(
                                link(("del-test-env", i), "Remove…", cx, move |s, _, cx| {
                                    let encoded =
                                        url::form_urlencoded::byte_serialize(del_repo.as_bytes())
                                            .collect::<String>();
                                    s.ask(
                                        format!("Remove test environment recipe for {del_repo}?"),
                                        Method::DELETE,
                                        format!("runner/test-environments?repo={encoded}"),
                                        None,
                                        cx,
                                    )
                                })
                                .text_color(rgb(RED)),
                            ),
                    ),
            );
        }
        body = body.child(envs_card);

        let online_runners: Vec<&Value> = array(v, "runners")
            .iter()
            .filter(|r| r["connected"].as_bool().unwrap_or(r["online"] != false))
            .collect();
        if online_runners.is_empty() {
            return body.child(meta("No online runners reported."));
        }
        for r in online_runners {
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
            d = d.child(self.pref_tabs(
                &[
                    "Overview",
                    "Host folders",
                    "Environment & cache",
                    "Placement",
                ],
                cx,
            ));
            if self.pref_tab() == 3 {
                return d.child(self.runner_placement(cx));
            }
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
            let id = field(r, "id");
            let id_sel = id.to_owned();
            let capacity = slots(r);
            let used = n(r, "running");
            let online = r["online"] != false;
            let connected = r["connected"].as_bool().unwrap_or(online);
            let state = field(r, "state");
            let (status_label, status_color, selector_state) = match (connected, state) {
                (true, "draining") => ("Draining", GOLD, "draining"),
                (true, "cordoned") => ("Cordoned", GOLD, "cordoned"),
                (true, _) => ("Online", GREEN, "online"),
                (false, "draining") => ("Offline · Draining", GOLD, "draining"),
                (false, "cordoned") => ("Offline · Cordoned", GOLD, "cordoned"),
                (false, _) => ("Offline", GOLD, "offline"),
            };
            let health_id = id_sel.clone();
            let health = pref_status(status_label, status_color)
                .debug_selector(move || format!("runner-health-{selector_state}-{health_id}"));
            let mut load = row().child(label(if connected {
                format!("{used} / {capacity}")
            } else {
                "—".into()
            }));
            if connected && capacity <= 10 {
                let bar_id = id_sel.clone();
                load = load.child(
                    row()
                        .gap(px(4.))
                        .debug_selector(move || format!("runner-load-bar-{bar_id}"))
                        .children((0..capacity).map(|j| {
                            div().size(px(12.)).rounded(px(3.)).bg(rgb(if j < used {
                                BLUE
                            } else {
                                BORDER
                            }))
                        })),
                )
            }
            let backend = match field(r, "backend") {
                "microvm" => "MicroVM",
                "host" => "Host",
                "bwrap" => "Bubblewrap",
                "fake" => "Fake",
                k => k,
            };
            let report = last_report(field(r, "heartbeat_at"));
            let can_activate = matches!(state, "draining" | "cordoned");
            let activate = can_activate.then(|| {
                let activate_id = id_sel.clone();
                let activate_sel = id_sel.clone();
                pref_button(link(
                    ("runner-activate", i),
                    "Activate",
                    cx,
                    move |s, w, cx| {
                        let encoded = url::form_urlencoded::byte_serialize(activate_id.as_bytes())
                            .collect::<String>()
                            .replace('+', "%20");
                        s.hub_write(
                            Method::PATCH,
                            format!("runner-nodes/{encoded}"),
                            Some(json!({"state": "active"})),
                            w,
                            cx,
                        );
                    },
                ))
                .disabled(self.hub.busy)
                .debug_selector(move || format!("runner-activate-{activate_sel}"))
            });
            list = list.when(i > 0, |p| p.child(rule())).child(
                pref_row()
                    .min_h(px(60.))
                    .debug_selector(move || format!("runner-row-{id_sel}"))
                    .child(hig::icon(Glyph::Monitor, MUTED, 18.))
                    .child(setting(id, backend.to_owned()))
                    .child(health.when(wide, |h| h.w(rems(10.))))
                    .child(load.when(wide, |l| l.w(rems(13.))))
                    .child(meta(report).when(wide, |m| m.w(rems(10.))))
                    .when_some(activate, |p, btn| p.child(btn)),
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

#[cfg(all(test, feature = "snapshots"))]
mod tests {
    use super::*;

    fn click(ui: &mut VisualTestContext, name: &'static str) {
        let bounds = ui
            .debug_bounds(name)
            .unwrap_or_else(|| panic!("Missing {name}"));
        ui.simulate_click(bounds.center(), Default::default());
        ui.run_until_parked();
    }

    #[gpui::test]
    fn runners_placement_keeps_targets_on_save_failure(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let writes = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let recorded = writes.clone();
        let mut view = None;
        let handle =
            cx.open_window(size(px(1100.), px(900.)), |w, cx| {
                let ws=cx.new(|cx|{
                let mut s=Workspace::new(w,cx);
                s.client=Some(crate::live::documents_fixture_result(cx,move |method,path,body|{
                    if path!="/api/v1/runner-nodes"{return Ok(json!({}));}
                    let policy=json!({"mode":"require","targets":["label:always-on","node:gke-0"]});
                    if method==Method::PUT {
                        assert_eq!(body,json!({"workload":"wisp","placement":policy}));
                        recorded.borrow_mut().push(body);
                        if recorded.borrow().len()==1{return Err("Offline");}
                    }
                    Ok(json!({"nodes":[],"defaults":{"wisp":policy}}))
                },|_|Vec::new()));
                s
            });
                view = Some(ws.clone());
                gpui_component::Root::new(ws, w, cx)
            });
        let ws = view.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.settings_page("runners", w, cx);
                s.switch_pref_tab(3, w, cx);
            })
        });
        ui.run_until_parked();
        click(&mut ui, "edit-wisp-placement");
        for expected in [true, false] {
            ui.update(|w, cx| ws.update(cx, |s, cx| s.submit_sheet(0, w, cx)));
            ui.run_until_parked();
            ui.read(|cx| assert_eq!(ws.read(cx).sheet_open(), expected));
        }
        assert_eq!(writes.borrow().len(), 2);
    }

    #[gpui::test]
    fn runners_environment_controls_prune_storage_and_refresh_nix_pin(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(Method, String)>::new()));
        let recorded = calls.clone();
        let mut view = None;
        let handle = cx.open_window(size(px(1100.), px(900.)), |w, cx| {
            let ws = cx.new(|cx| {
                let mut s = Workspace::new(w, cx);
                s.client = Some(crate::live::settings_fixture(cx, move |method, path, _| {
                    recorded.borrow_mut().push((method, path.to_owned()));
                    match path {
                        "/api/v1/runner" => {
                            json!({"online":true,"slots":4,"busy":0,"queued":0,"runners":[]})
                        }
                        "/api/v1/vm-deps/config" => json!({
                            "nixpkgs_channel":"nixos-unstable",
                            "nixpkgs_rev":"0123456789abcdef0123456789abcdef01234567",
                            "short_rev":"0123456",
                            "flake_ref":"github:NixOS/nixpkgs/0123456",
                            "auto_update":true,
                            "refresh_interval_days":14,
                            "approved_toolbox":["jq"]
                        }),
                        "/api/v1/runner/test-environments" => json!({"environments":[]}),
                        _ => json!({}),
                    }
                }));
                s
            });
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let ws = view.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);

        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.settings_page("runners", w, cx);
                s.switch_pref_tab(2, w, cx);
            })
        });
        ui.run_until_parked();

        click(&mut ui, "runner-prune-disks");
        click(&mut ui, "hub-Confirm");
        click(&mut ui, "runner-nix-refresh");

        let seen = calls.borrow();
        assert!(
            seen.iter()
                .any(|(m, p)| *m == Method::POST && p == "/api/v1/runner/storage/prune")
        );
        assert!(
            seen.iter()
                .any(|(m, p)| *m == Method::POST && p == "/api/v1/vm-deps/pin/refresh")
        );
    }

    #[gpui::test]
    fn runners_overview_renders_node_link_runners_online_with_load_bars(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut view = None;
        let handle = cx.open_window(size(px(1100.), px(900.)), |w, cx| {
            let ws = cx.new(|cx| {
                let mut s = Workspace::new(w, cx);
                s.client = Some(crate::live::settings_fixture(cx, move |_, path, _| {
                    match path {
                        "/api/v1/runner" => json!({
                            "online": true,
                            "slots": 10,
                            "busy": 1,
                            "queued": 0,
                            "runners": [
                                {"id":"mac-liam-s-macbook-pro-microvm","backend":"microvm","max_concurrent":4,"running":1,"online":true,"version":"0.9.4","heartbeat_at":"2026-12-19T07:42:12Z"},
                                {"id":"vesper-runner-0","backend":"host","max_concurrent":2,"running":0,"online":true,"version":"0.9.4","heartbeat_at":"2026-12-19T07:41:58Z"},
                                {"id":"mac-liam-s-macbook-pro-host","backend":"host","max_concurrent":4,"running":0,"online":true,"version":"0.9.4","heartbeat_at":"2026-12-19T07:42:12Z"},
                                {"id":"offline-node","backend":"host","max_concurrent":2,"running":0,"online":false,"version":"0.9.4"}
                            ]
                        }),
                        _ => json!({}),
                    }
                }));
                s
            });
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let ws = view.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);

        ui.update(|w, cx| ws.update(cx, |s, cx| s.settings_page("runners", w, cx)));
        ui.run_until_parked();

        for (row_sel, health_sel, bar_sel) in [
            (
                "runner-row-mac-liam-s-macbook-pro-microvm",
                "runner-health-online-mac-liam-s-macbook-pro-microvm",
                "runner-load-bar-mac-liam-s-macbook-pro-microvm",
            ),
            (
                "runner-row-vesper-runner-0",
                "runner-health-online-vesper-runner-0",
                "runner-load-bar-vesper-runner-0",
            ),
            (
                "runner-row-mac-liam-s-macbook-pro-host",
                "runner-health-online-mac-liam-s-macbook-pro-host",
                "runner-load-bar-mac-liam-s-macbook-pro-host",
            ),
        ] {
            assert!(ui.debug_bounds(row_sel).is_some(), "missing row {row_sel}");
            assert!(
                ui.debug_bounds(health_sel).is_some(),
                "missing Online badge {health_sel}"
            );
            assert!(
                ui.debug_bounds(bar_sel).is_some(),
                "missing load bar {bar_sel}"
            );
        }
        assert!(ui.debug_bounds("runner-row-offline-node").is_some());
        assert!(
            ui.debug_bounds("runner-health-offline-offline-node")
                .is_some()
        );
        assert!(ui.debug_bounds("runner-load-bar-offline-node").is_none());
    }

    #[gpui::test]
    fn runners_overview_surfaces_draining_and_cordoned_and_activates(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let calls = std::rc::Rc::new(std::cell::RefCell::new(
            Vec::<(Method, String, Value)>::new(),
        ));
        let recorded = calls.clone();
        let mut view = None;
        let handle = cx.open_window(size(px(1100.), px(900.)), |w, cx| {
            let ws = cx.new(|cx| {
                let mut s = Workspace::new(w, cx);
                s.client = Some(crate::live::settings_fixture(cx, move |method, path, body| {
                    recorded
                        .borrow_mut()
                        .push((method, path.to_owned(), body));
                    match path {
                        "/api/v1/runner" => json!({
                            "online": true,
                            "slots": 4,
                            "busy": 1,
                            "queued": 0,
                            "runners": [
                                {"id":"active-node","backend":"microvm","max_concurrent":4,"running":0,"online":true,"connected":true,"state":"active","version":"0.9.35","heartbeat_at":"2026-12-25T20:00:00Z"},
                                {"id":"vesper-runner-0","backend":"host","max_concurrent":2,"running":1,"online":false,"connected":true,"state":"draining","version":"0.9.35","heartbeat_at":"2026-12-25T20:00:00Z"},
                                {"id":"cordoned-node","backend":"host","max_concurrent":2,"running":0,"online":false,"connected":true,"state":"cordoned","version":"0.9.35","heartbeat_at":"2026-12-25T20:00:00Z"}
                            ]
                        }),
                        _ => json!({}),
                    }
                }));
                s
            });
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let ws = view.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);

        ui.update(|w, cx| ws.update(cx, |s, cx| s.settings_page("runners", w, cx)));
        ui.run_until_parked();

        assert!(
            ui.debug_bounds("runner-health-online-active-node")
                .is_some()
        );
        assert!(ui.debug_bounds("runner-activate-active-node").is_none());
        assert!(
            ui.debug_bounds("runner-health-draining-vesper-runner-0")
                .is_some()
        );
        assert!(
            ui.debug_bounds("runner-health-online-vesper-runner-0")
                .is_none()
        );
        assert!(ui.debug_bounds("runner-load-bar-vesper-runner-0").is_some());
        assert!(ui.debug_bounds("runner-activate-vesper-runner-0").is_some());
        assert!(
            ui.debug_bounds("runner-health-cordoned-cordoned-node")
                .is_some()
        );
        assert!(ui.debug_bounds("runner-activate-cordoned-node").is_some());

        click(&mut ui, "runner-activate-vesper-runner-0");
        assert!(calls.borrow().iter().any(|(m, p, b)| {
            *m == Method::PATCH
                && p == "/api/v1/runner-nodes/vesper-runner-0"
                && *b == json!({"state": "active"})
        }));
    }
}
