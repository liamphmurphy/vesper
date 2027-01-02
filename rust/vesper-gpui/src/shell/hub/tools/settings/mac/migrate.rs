//! Inline Instance Migration wizard in Settings → Backups → Restore & migrate.
use super::*;

pub(super) struct MigrateState {
    pub(super) open: bool,
    auth_token_mode: bool,
    remote_url: Entity<InputState>,
    profile_name: Entity<InputState>,
    owner_login: Entity<InputState>,
    owner_password: Entity<InputState>,
    pasted_token: Entity<InputState>,
    passphrase: Entity<InputState>,
    passphrase_confirm: Entity<InputState>,
    pre_sync_blobs: bool,
    replace_existing: bool,
    stage: String,
    headline: String,
    logs: Vec<String>,
    has_checkpoint: bool,
    switched: bool,
    can_switch: bool,
    restart_required: bool,
    error: Option<String>,
}

impl MigrateState {
    pub(super) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        Self {
            open: false,
            auth_token_mode: false,
            remote_url: cx
                .new(|cx| InputState::new(w, cx).placeholder("https://vesper.tailnet.ts.net")),
            profile_name: cx.new(|cx| {
                InputState::new(w, cx).placeholder("Profile name (optional, e.g. Home Server)")
            }),
            owner_login: cx.new(|cx| InputState::new(w, cx).placeholder("Owner username")),
            owner_password: cx.new(|cx| {
                InputState::new(w, cx)
                    .masked(true)
                    .placeholder("Owner password")
            }),
            pasted_token: cx.new(|cx| {
                InputState::new(w, cx)
                    .masked(true)
                    .placeholder("vcd_… owner device token")
            }),
            passphrase: cx.new(|cx| {
                InputState::new(w, cx)
                    .masked(true)
                    .placeholder("Handover passphrase (at least 12 characters)")
            }),
            passphrase_confirm: cx.new(|cx| {
                InputState::new(w, cx)
                    .masked(true)
                    .placeholder("Confirm handover passphrase")
            }),
            pre_sync_blobs: true,
            replace_existing: false,
            stage: "idle".into(),
            headline: String::new(),
            logs: Vec::new(),
            has_checkpoint: false,
            switched: false,
            can_switch: false,
            restart_required: false,
            error: None,
        }
    }

    fn is_working(&self) -> bool {
        matches!(self.stage.as_str(), "preflight" | "phase_a" | "phase_b")
    }
}

fn validate_passphrase(pass: &str, confirm: &str) -> Option<&'static str> {
    if pass.trim().chars().count() < 12 {
        return Some("Use at least 12 characters for the handover passphrase.");
    }
    if pass != confirm {
        return Some("The handover passphrases don’t match.");
    }
    None
}

impl Workspace {
    pub(in crate::shell) fn handle_migrate_event(&mut self, ev: &Value, cx: &mut Cx) {
        let m = &mut self.hub.tools.prefs.mac.migrate;
        if let Some(stage) = ev["stage"].as_str() {
            m.stage = stage.to_owned();
        }
        if let Some(headline) = ev["headline"].as_str() {
            m.headline = headline.to_owned();
        }
        if let Some(logs) = ev["logs"].as_array() {
            m.logs = logs
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
        }
        m.has_checkpoint = ev["hasCheckpoint"] == true;
        m.switched = ev["switched"] == true;
        m.can_switch = ev["canSwitch"] == true;
        m.restart_required = ev["restartRequired"] == true;
        m.error = ev["error"].as_str().map(str::to_owned);
        cx.notify();
    }

    pub(super) fn open_migrate_inline(&mut self, cx: &mut Cx) {
        self.hub.tools.prefs.mac.migrate.open = true;
        self.hub.tools.prefs.mac.migrate.error = None;
        if host::managed() {
            self.preferences_request(json!({"migrate": {"op": "status"}}), cx);
        }
        cx.notify();
    }

    pub(super) fn instance_migrate_panel(&self, cx: &Cx) -> Div {
        let m = &self.hub.tools.prefs.mac.migrate;
        let working = m.is_working();
        let remote_url = m.remote_url.read(cx).value().to_string();
        let profile_name = m.profile_name.read(cx).value().to_string();
        let owner_login = m.owner_login.read(cx).value().to_string();
        let owner_password = m.owner_password.read(cx).value().to_string();
        let pasted_token = m.pasted_token.read(cx).value().to_string();
        let pass = m.passphrase.read(cx).value().to_string();
        let pass_confirm = m.passphrase_confirm.read(cx).value().to_string();

        let pass_problem = validate_passphrase(&pass, &pass_confirm);
        let auth_ready = if m.auth_token_mode {
            let tok = pasted_token.trim();
            tok.starts_with("vcd_") && tok.len() > 8
        } else {
            !owner_login.trim().is_empty() && !owner_password.is_empty()
        };
        let can_start =
            !working && !remote_url.trim().is_empty() && auth_ready && pass_problem.is_none();

        let field_block = |title: &'static str, input: &Entity<InputState>| {
            stack()
                .gap_1()
                .child(meta(title))
                .child(Input::new(input).aria_label(title).disabled(working))
        };

        let auth_bar = row()
            .gap_1()
            .p_1()
            .rounded_lg()
            .bg(rgb(hig::SUNKEN))
            .child(
                tab("migrate-auth-pass", "Owner password", !m.auth_token_mode)
                    .disabled(working)
                    .debug_selector(|| "migrate-auth-password".into())
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.hub.tools.prefs.mac.migrate.auth_token_mode = false;
                        cx.notify();
                    })),
            )
            .child(
                tab("migrate-auth-tok", "Device token (vcd_)", m.auth_token_mode)
                    .disabled(working)
                    .debug_selector(|| "migrate-auth-token".into())
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.hub.tools.prefs.mac.migrate.auth_token_mode = true;
                        cx.notify();
                    })),
            );

        let mut panel = stack()
            .px_5()
            .py_4()
            .gap_4()
            .child(
                row()
                    .flex_wrap()
                    .gap_3()
                    .child(
                        stack()
                            .flex_1()
                            .min_w(rems(10.))
                            .gap_1()
                            .child(
                                label("Move Instance to Remote Server")
                                    .text_size(rems(1.))
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(meta(
                                "Streams Postgres catalog, blobs, git bundles, and sealed secrets resumably with SHA-256 deduplication. Your local data folder stays untouched.",
                            )),
                    )
                    .child(
                        pref_button(link("close-migrate", "Close", cx, |s, _, cx| {
                            s.hub.tools.prefs.mac.migrate.open = false;
                            cx.notify();
                        }))
                        .disabled(working)
                        .debug_selector(|| "migrate-close".into()),
                    ),
            )
            .when(m.restart_required, |p| {
                p.child(
                    pref_group().bg(rgb(hig::CAUTION)).child(
                        pref_row()
                            .child(setting(
                                "Restart Vesper to switch servers",
                                "Your profile selection is saved. Restart to connect to the selected server.",
                            ))
                            .child(
                                link("migrate-restart", "Restart Vesper", cx, |s, _, cx| {
                                    if s.safe_to_quit(cx) {
                                        cx.restart();
                                    }
                                })
                                .primary(),
                            ),
                    ),
                )
            })
            .child(field_block("Remote server URL", &m.remote_url))
            .child(field_block("Profile name (optional)", &m.profile_name))
            .child(auth_bar);

        if m.auth_token_mode {
            panel = panel.child(field_block("Owner device token (vcd_)", &m.pasted_token));
        } else {
            panel = panel
                .child(field_block("Owner username", &m.owner_login))
                .child(field_block("Owner password", &m.owner_password));
        }

        panel = panel
            .child(field_block(
                "Handover passphrase (seals SECRETS_KEY in transit)",
                &m.passphrase,
            ))
            .child(field_block("Confirm handover passphrase", &m.passphrase_confirm))
            .when_some(pass_problem.filter(|_| !pass.is_empty()), |p, msg| {
                p.child(pref_hint(msg, GOLD))
            })
            .child(
                row()
                    .flex_wrap()
                    .gap_3()
                    .child(setting(
                        "Pre-sync blobs online first (Phase A)",
                        "Transfers large attachments and git bundles before taking the catalog snapshot.",
                    ))
                    .child(
                        pref_switch(
                            "migrate-presync",
                            "Pre-sync blobs online first",
                            m.pre_sync_blobs,
                        )
                        .disabled(working)
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.hub.tools.prefs.mac.migrate.pre_sync_blobs ^= true;
                            cx.notify();
                        })),
                    ),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap_3()
                    .child(setting(
                        "Replace existing data on target server",
                        "Overwrites an already populated target workspace instead of requiring an empty one.",
                    ))
                    .child(
                        pref_switch(
                            "migrate-replace",
                            "Replace existing data on target server",
                            m.replace_existing,
                        )
                        .disabled(working)
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.hub.tools.prefs.mac.migrate.replace_existing ^= true;
                            cx.notify();
                        })),
                    ),
            )
            .when(m.replace_existing, |p| {
                p.child(pref_hint(
                    "Warning: existing data on the target server will be overwritten.",
                    GOLD,
                ))
            });

        if !m.headline.is_empty() {
            let tone = match m.stage.as_str() {
                "completed" => GREEN,
                "failed" => RED,
                _ => BLUE,
            };
            panel = panel.child(pref_hint(m.headline.clone(), tone));
        }
        if let Some(err) = &m.error {
            panel = panel.child(pref_hint(err.clone(), RED));
        }
        if !m.logs.is_empty() {
            let log_text = m.logs.join("\n");
            panel = panel.child(
                div()
                    .p_3()
                    .rounded_lg()
                    .bg(rgb(hig::SUNKEN))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .child(meta(log_text)),
            );
        }

        let mut footer = row().flex_wrap().gap_2().justify_end();
        if m.has_checkpoint && !working {
            footer = footer.child(
                hig::danger_action("migrate-clear-checkpoint", "Clear saved checkpoint").on_click(
                    cx.listener(|s, _, _, cx| {
                        s.preferences_request(json!({"migrate": {"op": "clearCheckpoint"}}), cx);
                    }),
                ),
            );
        }
        if working {
            footer = footer.child(
                link("migrate-cancel", "Cancel migration", cx, |s, _, cx| {
                    s.preferences_request(json!({"migrate": {"op": "cancel"}}), cx);
                })
                .danger(),
            );
        } else {
            let start_payload = json!({
                "migrate": {
                    "op": "start",
                    "remoteUrl": remote_url,
                    "profileName": profile_name,
                    "authMode": if m.auth_token_mode { "token" } else { "password" },
                    "ownerLogin": owner_login,
                    "ownerPassword": owner_password,
                    "pastedToken": pasted_token,
                    "handoverPassphrase": pass,
                    "preSyncBlobsFirst": m.pre_sync_blobs,
                    "replaceExisting": m.replace_existing,
                }
            });
            footer = footer.child(
                link(
                    "migrate-start",
                    if m.has_checkpoint {
                        "Resume migration"
                    } else {
                        "Start migration"
                    },
                    cx,
                    move |s, _, cx| {
                        s.preferences_request(start_payload.clone(), cx);
                    },
                )
                .primary()
                .disabled(!can_start)
                .debug_selector(|| "migrate-start".into()),
            );
        }
        if m.stage == "completed" && m.can_switch && !m.switched {
            footer = footer.child(
                link(
                    "migrate-switch-profile",
                    "Switch to remote server",
                    cx,
                    |s, _, cx| {
                        s.preferences_request(json!({"migrate": {"op": "switchProfile"}}), cx);
                    },
                )
                .primary()
                .debug_selector(|| "migrate-switch-remote".into()),
            );
        }
        if m.switched {
            footer = footer.child(
                hig::danger_action("migrate-rollback", "Roll back to Embedded Local Mac…")
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.form(
                            "Roll back to Embedded Local Mac?",
                            "Roll back",
                            vec![],
                            w,
                            cx,
                            |s, _, _, cx| {
                                s.preferences_request(
                                    json!({"migrate": {"op": "rollback"}}),
                                    cx,
                                );
                                Ok(())
                            },
                        )
                    })),
            );
        }

        pref_group().child(panel.child(rule()).child(footer))
    }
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
    fn instance_migrate_opens_inline_validates_passphrase_and_handles_events(
        cx: &mut TestAppContext,
    ) {
        assert!(validate_passphrase("short", "short").is_some());
        assert!(validate_passphrase("long-passphrase-1", "long-passphrase-2").is_some());
        assert!(validate_passphrase("long-passphrase-1", "long-passphrase-1").is_none());

        cx.update(gpui_component::init);
        let mut view = None;
        let handle = cx.open_window(size(px(1100.), px(960.)), |w, cx| {
            let ws = cx.new(|cx| {
                let mut s = Workspace::new(w, cx);
                let prefs: Value = serde_json::from_str(
                    &vesper_client_shell::settings::native_settings::sh_set_native_settings_defaults_json(),
                )
                .unwrap();
                s.apply_preferences(prefs, w, cx);
                s
            });
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let ws = view.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);

        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.settings_page("backups", w, cx);
                s.set_pref_tab(3, cx);
            })
        });
        ui.run_until_parked();

        click(&mut ui, "backups-open-migrate");
        assert!(ui.debug_bounds("migrate-auth-token").is_some());
        click(&mut ui, "migrate-auth-token");
        assert!(ui.debug_bounds("migrate-start").is_some());

        // Simulate completion event from VesperHost and confirm Switch button renders inline.
        ui.update(|_, cx| {
            ws.update(cx, |s, cx| {
                s.handle_migrate_event(
                    &json!({
                        "stage": "completed",
                        "headline": "Instance migrated and verified.",
                        "logs": ["Phase A: done", "Phase B: done"],
                        "hasCheckpoint": true,
                        "switched": false,
                        "canSwitch": true,
                        "restartRequired": false,
                    }),
                    cx,
                );
            })
        });
        ui.run_until_parked();
        assert!(ui.debug_bounds("migrate-switch-remote").is_some());
        click(&mut ui, "migrate-close");
        assert!(ui.debug_bounds("migrate-start").is_none());
    }
}
