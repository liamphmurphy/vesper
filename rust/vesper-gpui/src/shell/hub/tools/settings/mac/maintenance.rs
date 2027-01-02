use super::*;
fn capacity(gb: bool, value: u64) -> String {
    match (gb, value) {
        (true, 0) => "Automatic".into(),
        (true, n) => format!("{n} GB"),
        (false, 1) => "1 slot".into(),
        (false, n) => format!("{n} slots"),
    }
}
fn stamp(raw: &str) -> String {
    raw.parse::<jiff::Timestamp>()
        .map(|t| {
            t.to_zoned(jiff::tz::TimeZone::system())
                .strftime("%b %-d at %-I:%M %p")
                .to_string()
        })
        .unwrap_or_else(|_| raw.to_owned())
}
impl Workspace {
    fn number_picker(
        &self,
        path: &'static str,
        name: &str,
        options: Vec<(String, String)>,
        cx: &Cx,
    ) -> AnyElement {
        let native = &self.desktop.preferences;
        models::picker(
            path.into(),
            name.into(),
            &value(native, path).to_string(),
            options,
            !enabled(native, path),
            cx,
            move |s, raw, _, cx| {
                if let Ok(num) = raw.parse::<u64>() {
                    s.preferences_request(json!({"patch":patch(path,json!(num))}), cx);
                }
            },
        )
    }

    pub(super) fn power_pane(&self, cx: &Cx) -> Div {
        let native = &self.desktop.preferences;
        let status = &native["status"];
        let saved = &native["stack"];
        let mut d = pref_body()
            .child(self.pref_tabs(&["Embedded stack", "Sleep & battery", "Certificates"], cx));
        match self.pref_tab() {
            1 => {
                return d.child(section(
                    "Sleep & battery",
                    group([
                        self.mac_flag(
                            "power.preventSleepWhileRunning",
                            "Prevent sleep while runs are active",
                            None,
                            "",
                            cx,
                        ),
                        option(None, "On sleep", "").child(self.segments(
                            "power.onSleep",
                            &[("keep", "Keep running"), ("pause", "Pause runs")],
                            cx,
                        )),
                        self.mac_flag("power.warnOnBattery", "Warn on battery power", None, "", cx),
                        self.mac_flag(
                            "power.confirmQuitWithActiveRuns",
                            "Ask before quitting while a run is active",
                            None,
                            "",
                            cx,
                        ),
                        self.mac_flag(
                            "power.easeOffWhenHot",
                            "Ease off when this Mac gets hot",
                            None,
                            "",
                            cx,
                        ),
                    ]),
                ));
            }
            2 => {
                let ca = lines(saved, "extraCaFiles");
                let files = ca.iter().enumerate().map(|(i, file)| {
                    let mut next = ca.clone();
                    next.remove(i);
                    pref_row()
                        .child(meta(file.clone()).flex_1().min_w_0())
                        .child(
                            hig::danger_action(("remove-ca", i), "Remove").on_click(cx.listener(
                                move |s, _, _, cx| {
                                    s.preferences_request(
                                        json!({"patch":{"stack":{"extraCaFiles":next}}}),
                                        cx,
                                    )
                                },
                            )),
                        )
                });
                return d
                    .child(
                        pref_header("Extra CA certificates").child(pref_button(system(
                            "certificates",
                            "Add…",
                            cx,
                        ))),
                    )
                    .child(if ca.is_empty() {
                        pref_hint("No extra certificates installed.", MUTED)
                    } else {
                        group(files).child(pref_row().child(
                            hig::danger_action("clear-ca", "Clear all").on_click(cx.listener(
                                |s, _, _, cx| {
                                    s.preferences_request(
                                        json!({"patch":{"stack":{"extraCaFiles":[]}}}),
                                        cx,
                                    )
                                },
                            )),
                        ))
                    })
                    .child(pref_hint(
                        "Certificate changes take effect after a local stack restart.",
                        MUTED,
                    ));
            }
            _ => {}
        }
        let changes = usize::from(
            status["runningSlots"].is_number() && status["runningSlots"] != saved["runnerSlots"],
        ) + usize::from(status["memoryPending"] == true)
            + usize::from(status["certificatesPending"] == true);
        let runner = self.hub.data("Runner");
        if self.desktop.embedded {
            let title = match changes {
                0 => "Local server".into(),
                1 => "Restart needed for one change".into(),
                2 => "Restart needed for two changes".into(),
                _ => format!("Restart needed for {changes} changes"),
            };
            let hint = match runner["busy"].as_u64() {
                Some(1) => "1 run is active. Restarting the local stack can interrupt it.".into(),
                Some(count) => format!(
                    "{count} runs are active. Restarting the local stack can interrupt them."
                ),
                _ => "Restarting the local stack can interrupt active runs.".into(),
            };
            d = d.child(
                pref_group()
                    .when(changes > 0, |g| g.bg(rgb(hig::CAUTION)))
                    .child(
                        option(
                            Some(if changes > 0 {
                                Glyph::TriangleAlert
                            } else {
                                Glyph::Cpu
                            }),
                            &title,
                            &hint,
                        )
                        .child(pref_button(system(
                            "review-restart",
                            "Review restart…",
                            cx,
                        ))),
                    ),
            );
        } else {
            d=d.child(pref_hint("This connection uses a separately managed server. These preferences apply to this Mac’s local stack.",MUTED));
        }
        let memory = native["memoryGB"].as_u64().unwrap_or(129);
        let mut sizes = vec![0, 4, 8, 12, 16, 24, 32, 48, 64, 96, 128];
        if let Some(v) = saved["vmMemoryGb"].as_u64()
            && !sizes.contains(&v)
        {
            sizes.push(v);
            sizes.sort_unstable();
        }
        sizes.retain(|&v| v < memory || saved["vmMemoryGb"] == v);
        let choices = |gb: bool, values: Vec<u64>| {
            values
                .into_iter()
                .map(|v| (v.to_string(), capacity(gb, v)))
                .collect()
        };
        let capacity_row = |name: &str, hint: &str, key: &str, gb: bool, picker: AnyElement| {
            let now = status[key]
                .as_u64()
                .map(|v| capacity(gb, v))
                .unwrap_or_else(|| "—".into());
            option(None, name, hint)
                .child(
                    meta(if self.roomy(cx) {
                        now
                    } else {
                        format!("Running now   ·   {now}")
                    })
                    .w(px(185.)),
                )
                .child(div().w(px(176.)).child(picker))
        };
        d.child(
            stack()
                .gap_3()
                .child(pref_header("Agent capacity"))
                .when(self.roomy(cx), |d| {
                    d.child(
                        row()
                            .px_5()
                            .gap_3()
                            .child(meta("Setting").flex_1())
                            .child(meta("Running now").w(px(185.)))
                            .child(meta("After restart").w(px(176.))),
                    )
                })
                .child(group([
                    capacity_row(
                        "Concurrent runner slots",
                        "Maximum number of local runs at once.",
                        "runningSlots",
                        false,
                        self.number_picker(
                            "stack.runnerSlots",
                            "Concurrent runner slots",
                            choices(false, (1..=32).collect()),
                            cx,
                        ),
                    ),
                    capacity_row(
                        "Memory per agent VM",
                        "Applies to each virtual machine.",
                        "runningMemory",
                        true,
                        self.number_picker(
                            "stack.vmMemoryGb",
                            "Memory per agent VM",
                            choices(true, sizes),
                            cx,
                        ),
                    ),
                ])),
        )
        .child(section(
            "Startup & recovery",
            group([
                option(
                    None,
                    "Minimum free disk space",
                    "Local services wait until this much disk space is available.",
                )
                .child(self.field_button(
                    "stack.minFreeDiskGb",
                    "Minimum free disk space (GB)",
                    " GB  ⌄",
                    cx,
                )),
                self.mac_flag(
                    "stack.autoRestart",
                    "Restart crashed services automatically",
                    None,
                    "",
                    cx,
                ),
            ]),
        ))
    }

    pub(super) fn backups_pane(&self, cx: &Cx) -> Div {
        let native = &self.desktop.preferences;
        let status = &native["status"];
        let export = &native["backups"]["export"];
        let mut d = pref_body().child(self.pref_tabs(
            &[
                "Scheduled exports",
                "Encryption",
                "Time Machine",
                "Restore & migrate",
            ],
            cx,
        ));
        match self.pref_tab() {
            1 => return d.child(self.desktop_settings("backups", cx)),
            2 => {
                return d.child(section(
                    "Time Machine",
                    self.flags(
                        &[(
                            "backups.excludeFromTimeMachine",
                            "Exclude rebuildable files from Time Machine",
                        )],
                        cx,
                    ),
                ));
            }
            3 => {
                let open = self.hub.tools.prefs.mac.migrate.open;
                return d
                    .child(section(
                        "Restore & migrate",
                        group([
                            option(
                                Some(Glyph::Database),
                                "Restore from a backup",
                                "Choose an export file to import.",
                            )
                            .child(pref_button(service("import", "Import backup…", cx))),
                            option(
                                Some(Glyph::Network),
                                "Migrate instance",
                                "Move this local instance to a remote server or resume a migration.",
                            )
                            .child(
                                pref_button(link(
                                    "migrate",
                                    "Migrate instance…",
                                    cx,
                                    |s, _, cx| s.open_migrate_inline(cx),
                                ))
                                .debug_selector(|| "backups-open-migrate".into()),
                            ),
                        ]),
                    ))
                    .when(open, |d| d.child(self.instance_migrate_panel(cx)));
            }
            _ => {}
        }
        let folder = field(export, "folder");
        let failed = status["exportFailed"] == true;
        if failed {
            let title = match field(status, "failedAt") {
                "" | "never" => "The latest export failed".to_owned(),
                when => format!("The latest export failed · {when}"),
            };
            d = d.child(
                pref_group().bg(rgb(hig::CAUTION)).child(
                    option(
                        Some(Glyph::TriangleAlert),
                        &title,
                        "Check the backup drive and available space or choose another folder.",
                    )
                    .child(pref_button(system("folder", "Choose folder…", cx))),
                ),
            );
        }
        let mut intervals = vec![6, 12, 24, 168];
        if let Some(saved) = export["everyHours"].as_u64()
            && !intervals.contains(&saved)
        {
            intervals.push(saved);
            intervals.sort_unstable();
        }
        let mut frequency = row().flex_wrap().p_1().rounded_lg().bg(rgb(hig::SUNKEN));
        for hours in intervals {
            let label = match hours {
                24 => "Daily".into(),
                168 => "Weekly".into(),
                n => format!("Every {n} h"),
            };
            frequency = frequency.child(
                tab(
                    ("frequency", hours as usize),
                    label,
                    export["everyHours"] == hours,
                )
                .disabled(export["enabled"] != true)
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.preferences_request(
                        json!({"patch":{"backups":{"export":{"everyHours":hours}}}}),
                        cx,
                    )
                })),
            );
        }
        let last = match field(status, "lastExport") {
            "" | "never" => "No successful export yet",
            t => t,
        };
        let path = field(status, "lastExportPath");
        let location = match field(status, "lastExportSize") {
            "" => path.to_owned(),
            size => format!("{path}   ·   {size}"),
        };
        d.child(
            stack()
                .gap_3()
                .child(
                    pref_header("Last successful backup")
                        .when(status["lastExportEncrypted"] == true, |r| {
                            r.child(pref_status("Encrypted", hig::GREEN))
                        }),
                )
                .child(group([option(Some(Glyph::Database), last, &location)
                    .when(!path.is_empty(), |r| {
                        r.child(system("reveal-export", "Show in Finder  ↗", cx))
                    })])),
        )
        .child(section(
            "Schedule",
            group([
                self.mac_flag(
                    "backups.export.enabled",
                    "Export backups automatically",
                    None,
                    "",
                    cx,
                ),
                option(None, "Frequency", "").child(frequency),
                option(None, "Retention", "").child(
                    self.number_picker(
                        "backups.export.keep",
                        "Retention",
                        (1..=100)
                            .map(|v| {
                                (
                                    v.to_string(),
                                    if v == 1 {
                                        "Latest export".into()
                                    } else {
                                        format!("{v} most recent exports")
                                    },
                                )
                            })
                            .collect(),
                        cx,
                    ),
                ),
            ]),
        ))
        .child(pref_hint(
            "Restoring an encrypted export requires its original password.",
            MUTED,
        ))
        .child(group([option(
            Some(Glyph::Folder),
            "Scheduled export folder",
            folder,
        )
        .when(!failed, |r| r.child(system("folder", "Choose folder…", cx)))
        .child(
            system(
                "export-now",
                if status["exporting"] == true {
                    "Exporting…"
                } else {
                    "Export to folder"
                },
                cx,
            )
            .disabled(folder.is_empty() || status["exporting"] == true),
        )]))
    }

    pub(super) fn companion_pane(&self, cx: &Cx) -> Div {
        let data = self.hub.data("Devices");
        if !data.is_object() {
            return pref_hint(
                if self.hub.pending.contains_key("Devices") {
                    "Loading devices…"
                } else {
                    "Companion status unavailable."
                },
                MUTED,
            );
        }
        let enabled = data["enabled"] == true;
        let name = field(data, "host_name");
        let devices = array(data, "devices");
        let rows = devices.iter().enumerate().map(|(i, device)| {
            let id = string(device, "id");
            let title = field(device, "name");
            let empty = id.is_empty();
            let active = self.hub.tools.prefs.mac.revoke.as_ref() == Some(&id);
            let raw = field(device, "last_used_at");
            let last = format!("Last used {}", stamp(raw));
            // The service reports last use, not a live connection heartbeat.
            let recent = raw.parse::<jiff::Timestamp>().is_ok_and(|t| {
                (0..300).contains(&(jiff::Timestamp::now().as_second() - t.as_second()))
            });
            let item = option(Some(Glyph::Smartphone), title, &last).child(pref_status(
                if recent { "Recently active" } else { "Paired" },
                if recent { hig::GREEN } else { MUTED },
            ));
            let mut row_item = stack().child(item.when(!active, |r| {
                r.child(
                    link(("revoke", i), "Revoke…", cx, {
                        let id = id.clone();
                        move |s, _, _| s.hub.tools.prefs.mac.revoke = Some(id.clone())
                    })
                    .text_color(rgb(RED)),
                )
            }));
            if active {
                row_item = row_item.child(
                    div().px_5().pb_4().child(
                        stack()
                            .p_4()
                            .rounded_lg()
                            .gap_2()
                            .bg(rgb(hig::NEGATIVE))
                            .child(label(format!("Revoke access for {title}?")))
                            .child(meta(format!(
                                "This phone will need to pair again to reconnect to {name}."
                            )))
                            .child(
                                row()
                                    .flex_wrap()
                                    .justify_end()
                                    .child(link("cancel-revoke", "Cancel", cx, |s, _, _| {
                                        s.hub.tools.prefs.mac.revoke = None
                                    }))
                                    .child(
                                        link(
                                            "confirm-revoke",
                                            "Revoke access",
                                            cx,
                                            move |s, w, cx| {
                                                s.hub.tools.prefs.mac.revoke = None;
                                                s.hub_write(
                                                    Method::DELETE,
                                                    format!("companion/devices/{id}"),
                                                    None,
                                                    w,
                                                    cx,
                                                )
                                            },
                                        )
                                        .disabled(self.hub.busy || empty)
                                        .danger(),
                                    ),
                            ),
                    ),
                );
            }
            row_item
        });
        let header = pref_header("Companion service").when(self.desktop.embedded, |r| {
            r.child(link(
                "connection-settings",
                "Connection settings  ↗",
                cx,
                |_, _, cx| host::send("companion", cx),
            ))
        });
        let service = option(
            Some(Glyph::Monitor),
            name,
            if enabled {
                "Companion enabled   ·   Encrypted connection"
            } else {
                "Companion disabled"
            },
        )
        .child(pref_status(
            if enabled { "Listening" } else { "Disabled" },
            if enabled { hig::GREEN } else { MUTED },
        ));
        pref_body()
            .child(stack().gap_3().child(header).child(group([service])))
            .child(section("Paired devices",if devices.is_empty(){pref_hint("No paired devices.",MUTED)}else{group(rows)}))
            .when(self.desktop.embedded,|d|d.child(pref_hint("Pairing opens a separate window on this Mac. The QR code stays in that window.",BLUE)))
    }

    pub(super) fn updates_pane(&self, cx: &Cx) -> Div {
        let status = &self.desktop.preferences["status"];
        let version = status["version"]
            .as_str()
            .unwrap_or(include_str!("../../../../../../../../VERSION").trim());
        let arch = if cfg!(target_arch = "aarch64") {
            "Apple silicon"
        } else {
            std::env::consts::ARCH
        };
        let mut d = pref_body().child(section(
            "Installed",
            group([pref_row()
                .py_5()
                .child(hig::icon(Glyph::Sparkles, BLUE, 30.))
                .child(setting(
                    &format!("Vesper {version}"),
                    format!("macOS   ·   {arch}"),
                ))
                .child(meta(match field(status, "lastChecked") {
                    "" | "never" => "Never checked".to_owned(),
                    t => format!("Checked {t}"),
                }))]),
        ));
        let available = field(status, "available");
        let stage = field(status, "updateStage");
        if !available.is_empty() || !stage.is_empty() {
            let heading = if !stage.is_empty() {
                stage.to_owned()
            } else {
                format!("Vesper {available}")
            };
            d = d.child(
                stack()
                    .gap_3()
                    .child(
                        pref_header("Available update").when(!available.is_empty(), |r| {
                            r.child(system("release-notes", "Release notes  ↗", cx))
                        }),
                    )
                    .child(
                        pref_group()
                            .p_5()
                            .gap_4()
                            .child(
                                row()
                                    .child(hig::icon(Glyph::Download, BLUE, 18.))
                                    .child(label(heading).flex_1())
                                    .when_some(status["progress"].as_f64(), |r, p| {
                                        r.child(
                                            label(format!("{:.0}%", 100. * p))
                                                .text_color(rgb(BLUE)),
                                        )
                                    }),
                            )
                            .when_some(status["progress"].as_f64(), |r, p| {
                                r.child(hig::meter(p as f32, BLUE))
                            })
                            .when(stage.starts_with("Downloading"), |g| {
                                g.child(
                                    row()
                                        .flex_wrap()
                                        .child(meta(string(status, "bytes")).flex_1())
                                        .child(meta("You can keep working during the download.")),
                                )
                            }),
                    ),
            );
        }
        d.child(section(
            "Update preferences",
            group([self.mac_flag(
                "updates.checkEnabled",
                "Automatically check for updates",
                Some(Glyph::RefreshCw),
                "Vesper will ask before installing and restarting.",
                cx,
            )]),
        ))
    }
}
