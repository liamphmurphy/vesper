use super::credentials::PROVIDERS;
use super::*;

use vesper_client_shell::settings::settings_helpers::sh_set_provider_missing_connection_names;

fn usage(personas: &[Value], harness: &str) -> Option<String> {
    if harness.is_empty() {
        return None;
    }
    let mut users = personas
        .iter()
        .filter(|v| v["default_harness"] == harness)
        .map(|v| field(v, "name"))
        .filter(|name| !name.is_empty());
    let first = users.next()?;
    Some(match users.count() {
        0 => format!("Used by {first}"),
        1 => format!("Used by {first} and 1 other persona"),
        n => format!("Used by {first} and {n} other personas"),
    })
}

fn mailbox_change(a: &Value, key: &'static str, title: &'static str, cx: &Cx) -> Button {
    let path = format!("mail/accounts/{}", field(a, "id"));
    let email = string(a, "email");
    let on = if key == "dry_run" {
        a[key] != false
    } else {
        a[key] == true
    };
    link(key, title, cx, move |s, _, cx| {
        s.ask(
            format!(
                "{} for {email}?",
                match title {
                    "Live…" => "Apply live triage actions to incoming mail",
                    "Dry run" => "Switch to dry run",
                    _ => title.trim_end_matches('…'),
                }
            ),
            Method::PATCH,
            path.clone(),
            Some(json!({(key):!on})),
            cx,
        )
    })
    .disabled(!valid(field(a, "id")))
}

impl Workspace {
    pub(super) fn provider_credentials(&self, cx: &Cx) -> Div {
        let mut d = pref_body();
        let target = self.hub.tools.prefs.target.as_ref();
        let focus = target.and_then(|t| t.secret_id.as_deref());
        let api = target.is_some_and(|t| t.secrets_tab == "api");
        if api || focus.is_some() {
            d = d.child(link(
                "all-credentials",
                "‹ All credentials",
                cx,
                |s, w, cx| s.settings_page("secrets", w, cx),
            ));
        }
        for (key, path, title, add) in [
            (
                "Credentials",
                "secrets",
                "Provider credentials",
                "+  Add credential…",
            ),
            (
                "API secrets",
                "api-secrets",
                "API secrets",
                "+  Add secret…",
            ),
        ] {
            if (api || focus.is_some()) && api != (path == "api-secrets") {
                continue;
            }
            let data = self.hub.data(key);
            let can_store = data["key_configured"] == true;
            let mut section = stack().gap_2().child(heading(
                title,
                link(path, add, cx, move |s, w, cx| {
                    s.secret_form(title, "", path, w, cx)
                })
                .disabled(!can_store),
            ));
            if data["key_configured"] == false {
                section = section.child(pref_hint(
                    "The server needs an encryption key before it can store credentials.",
                    hig::ORANGE,
                ));
            }
            let secrets = array(data, "secrets");
            let secrets = if let Some(id) = focus {
                let Some(secret) = secrets.iter().find(|v| v["id"] == id) else {
                    return d.child(meta(if self.hub.pending.contains_key(key) {
                        "Opening credential…"
                    } else {
                        "This credential is unavailable."
                    }));
                };
                std::slice::from_ref(secret)
            } else {
                secrets
            };
            let mut group = pref_group();
            if path == "secrets" {
                let known = array(data, "known");
                let missing = sh_set_provider_missing_connection_names(
                    secrets.iter().map(|v| string(v, "name")).collect(),
                );
                let mut rows = Vec::new();
                for provider in PROVIDERS {
                    let name = provider.secret;
                    let meta = known.iter().find(|v| v["name"] == name);
                    let saved = secrets.iter().find(|v| v["name"] == name);
                    if saved.is_some() || (focus.is_none() && meta.is_some()) {
                        rows.push((provider.name, saved, meta, Some(provider)));
                    }
                }
                for v in secrets {
                    if !PROVIDERS.iter().any(|h| v["name"] == h.secret) {
                        rows.push((
                            field(v, "name"),
                            Some(v),
                            known.iter().find(|k| k["name"] == v["name"]),
                            None,
                        ));
                    }
                }
                for (i, &(name, saved, meta, provider)) in rows.iter().enumerate() {
                    let secret = saved
                        .map(|v| string(v, "name"))
                        .or_else(|| meta.map(|v| string(v, "name")))
                        .unwrap_or_default();
                    let required =
                        data["harness_keys_required"] == true && missing.contains(&secret);
                    let host_login = provider.is_some_and(|p| p.harness.is_some())
                        && data["harness_keys_required"] == false;
                    let (state, color, action) = if host_login {
                        ("Host CLI", MUTED, "Manage…")
                    } else if saved.is_some() {
                        ("Configured", GREEN, "Manage…")
                    } else if required {
                        ("Credential required", hig::ORANGE, "Set up…")
                    } else {
                        ("Not configured", MUTED, "Set up…")
                    };
                    let hint = usage(
                        self.hub.rows("Personas", "personas"),
                        provider.and_then(|h| h.harness).unwrap_or_default(),
                    )
                    .or_else(|| meta.map(|m| string(m, "description")))
                    .or_else(|| saved.map(|v| string(v, "grants_scope")))
                    .unwrap_or_default();
                    let mut r = list_row(i, 67.)
                        .child(detail(Glyph::KeyRound, name, hint))
                        .child(pref_status(state, color).w(rems(12.)));
                    if let Some(h) = provider {
                        r = r.child(
                            pref_button(
                                link(("manage-provider", i), action, cx, move |s, w, cx| {
                                    s.manage_provider(h, w, cx);
                                })
                                .accessibility_label(format!("Manage {name} credentials"))
                                .disabled(!can_store && !host_login),
                            )
                            .when(color == hig::ORANGE, |b| b.primary()),
                        );
                    } else if let Some(saved) = saved {
                        let scope = string(saved, "grants_scope");
                        r = r.child(pref_button(
                            link(("manage-provider", i), action, cx, move |s, w, cx| {
                                s.replace_credential(secret.clone(), scope.clone(), w, cx);
                            })
                            .accessibility_label(format!("Manage {name} credentials"))
                            .disabled(!can_store),
                        ));
                    }
                    if let Some(v) = saved {
                        let delete =
                            remove(string(v, "name"), format!("secrets/{}", field(v, "id")), cx);
                        r = r.child(
                            more(("credential", i), name)
                                .dropdown_menu(move |menu, _, _| menu.item(delete())),
                        );
                    }
                    group = group.child(r);
                }
                if rows.is_empty() {
                    group =
                        group.child(pref_row().child(meta("No provider credentials configured.")))
                }
            } else {
                if self.roomy(cx) {
                    section = section.child(
                        row()
                            .px_5()
                            .child(meta("Name").w(relative(0.31)))
                            .child(meta("Space").w(relative(0.26)))
                            .child(meta("Allowed hosts")),
                    );
                }
                for (i, v) in secrets.iter().enumerate() {
                    let space = if v["space_id"].is_string() {
                        self.hub
                            .rows("Settings spaces", "spaces")
                            .iter()
                            .find(|space| space["id"] == v["space_id"])
                            .map(|space| string(space, "name"))
                            .unwrap_or_else(|| "Restricted Space".into())
                    } else {
                        "All Spaces".into()
                    };
                    let id = string(v, "id");
                    let name = string(v, "name");
                    let delete = remove(name.clone(), format!("api-secrets/{id}"), cx);
                    let owner = cx.weak_entity();
                    let edit_v = v.clone();
                    let logs_id = id.clone();
                    let logs_name = name.clone();
                    group = group.child(
                        list_row(i, 60.)
                            .child(
                                row()
                                    .w(relative(0.31))
                                    .min_w(rems(8.))
                                    .child(hig::icon(Glyph::Lock, MUTED, 16.))
                                    .child(
                                        label(name.clone())
                                            .font_family("Menlo")
                                            .text_size(rems(0.8125))
                                            .truncate(),
                                    ),
                            )
                            .child(div().w(relative(0.26)).min_w(rems(6.)).child(space))
                            .child(
                                meta(lines(v, "allowed_hosts").join(", "))
                                    .flex_1()
                                    .min_w(rems(8.)),
                            )
                            .when(v["kind"] == "oauth" && valid(&id), |row| {
                                let signed_in = !field(&v["oauth"], "signed_in_at").is_empty();
                                row.child(
                                    sign_in_button(i, v, OAuth::Secret, signed_in, cx)
                                        .disabled(!can_store),
                                )
                            })
                            .child(
                                more(("api-secret", i), field(v, "name")).dropdown_menu(
                                    move |menu, _, _| {
                                        let (owner_edit, owner_logs) =
                                            (owner.clone(), owner.clone());
                                        let edit_v = edit_v.clone();
                                        let logs_id = logs_id.clone();
                                        let logs_name = logs_name.clone();
                                        menu.item(PopupMenuItem::new("Edit…").on_click(
                                            move |_, w, cx| {
                                                let _ = owner_edit.update(cx, |s, cx| {
                                                    let path = format!(
                                                        "api-secrets/{}",
                                                        field(&edit_v, "id")
                                                    );
                                                    s.form(
                                                        format!(
                                                            "Edit {}",
                                                            field(&edit_v, "name")
                                                        ),
                                                        "Save",
                                                        vec![
                                                            item(
                                                                "Allowed hosts · comma separated",
                                                                lines(&edit_v, "allowed_hosts")
                                                                    .join(", "),
                                                            ),
                                                            Field(
                                                                "New value · leave blank to keep",
                                                                String::new(),
                                                                0,
                                                            ),
                                                            item(
                                                                "Read policy · allow, ask, or deny",
                                                                if field(&edit_v, "read_policy")
                                                                    .is_empty()
                                                                {
                                                                    "ask"
                                                                } else {
                                                                    field(&edit_v, "read_policy")
                                                                },
                                                            ),
                                                            item(
                                                                "Write policy · allow, ask, or deny",
                                                                if field(&edit_v, "write_policy")
                                                                    .is_empty()
                                                                {
                                                                    "ask"
                                                                } else {
                                                                    field(&edit_v, "write_policy")
                                                                },
                                                            ),
                                                        ],
                                                        w,
                                                        cx,
                                                        move |s, f, w, cx| {
                                                            let hosts = parts(
                                                                &f["Allowed hosts · comma separated"],
                                                            );
                                                            if hosts.is_empty() {
                                                                return Err(
                                                                    "Enter at least one allowed host."
                                                                        .into(),
                                                                );
                                                            }
                                                            let mut body = json!({
                                                                "allowed_hosts": hosts,
                                                                "read_policy": f["Read policy · allow, ask, or deny"].trim(),
                                                                "write_policy": f["Write policy · allow, ask, or deny"].trim(),
                                                            });
                                                            let val = f["New value · leave blank to keep"].trim();
                                                            if !val.is_empty() {
                                                                body["value"] = json!(val);
                                                            }
                                                            s.hub_write(
                                                                Method::PATCH,
                                                                path.clone(),
                                                                Some(body),
                                                                w,
                                                                cx,
                                                            );
                                                            Ok(())
                                                        },
                                                    );
                                                });
                                            },
                                        ))
                                        .item(
                                            PopupMenuItem::new("Call logs…").on_click(
                                                move |_, w, cx| {
                                                    let _ = owner_logs.update(cx, |s, cx| {
                                                        let title = format!(
                                                            "{logs_name} · recent calls"
                                                        );
                                                        s.request(
                                                            Method::GET,
                                                            format!(
                                                                "/api/v1/api-secrets/{logs_id}/calls"
                                                            ),
                                                            None,
                                                            w,
                                                            cx,
                                                            move |s, res, w, cx| match res {
                                                                Ok(v) => {
                                                                    let text =
                                                                        serde_json::to_string_pretty(
                                                                            &v,
                                                                        )
                                                                        .unwrap_or_else(|_| {
                                                                            "{}".into()
                                                                        });
                                                                    s.result_sheet(
                                                                        &title, &text, w, cx,
                                                                    );
                                                                }
                                                                Err(e) => {
                                                                    s.hub.notice = Some(e.into())
                                                                }
                                                            },
                                                        );
                                                    });
                                                },
                                            ),
                                        )
                                        .item(delete())
                                    },
                                ),
                            ),
                    );
                }
                if secrets.is_empty() {
                    group = group.child(pref_row().child(meta("No API secrets configured.")))
                }
            }
            d = d.child(section.child(group));
        }
        d.child(
            row()
                .child(hig::icon(Glyph::ShieldCheck, MUTED, 16.))
                .child(meta(
                    "Only names and access rules appear here. Secret values stay hidden.",
                )),
        )
    }

    pub(super) fn mail_settings(&self, cx: &Cx) -> Div {
        let primary = &self.hub.data("Mail account")["account"];
        let mut mailboxes = self
            .hub
            .rows("Mailboxes", "accounts")
            .iter()
            .collect::<Vec<_>>();
        if mailboxes.is_empty() && primary.is_object() {
            mailboxes.push(primary)
        }
        let selected = self.hub.tools.prefs.integrations.mailbox.as_deref();
        let account = mailboxes
            .iter()
            .copied()
            .find(|a| Some(field(a, "id")) == selected)
            .or_else(|| mailboxes.iter().copied().find(|a| a["is_primary"] == true))
            .or_else(|| mailboxes.first().copied());
        let mut d = pref_body().child(self.pref_tabs(
            &[
                &format!("Mailboxes   {}", mailboxes.len()),
                "Triage rules",
                "Delivery",
            ],
            cx,
        ));
        let rules = self.hub.rows("Rules", "rules");
        if self.pref_tab() == 1 {
            let add_rule = link("add-mail-rule", "+  New rule…", cx, |s, w, cx| {
                s.form(
                    "New mail triage rule",
                    "Create rule",
                    vec![
                        item("Name", ""),
                        item("Match field · from, subject, or to", "subject"),
                        item("Match value", ""),
                        item("Action · keep, move, archive, or delete", "move"),
                        item("Target folder · for move", ""),
                    ],
                    w,
                    cx,
                    |s, f, w, cx| {
                        let match_field =
                            required(&f["Match field · from, subject, or to"])?.to_lowercase();
                        let match_value = required(&f["Match value"])?;
                        let action =
                            required(&f["Action · keep, move, archive, or delete"])?.to_lowercase();
                        let target_folder = f["Target folder · for move"].trim().to_owned();
                        if action == "move" && target_folder.is_empty() {
                            return Err("Enter a target folder for move rules.".into());
                        }
                        s.hub_write(
                            Method::POST,
                            "mail/rules".into(),
                            Some(json!({
                                "name": f["Name"].trim(),
                                "match_field": match_field,
                                "match_value": match_value,
                                "action": action,
                                "target_folder": target_folder,
                                "enabled": true,
                            })),
                            w,
                            cx,
                        );
                        Ok(())
                    },
                )
            });
            let mut group = pref_group();
            for (i, v) in rules.iter().enumerate() {
                let id = string(v, "id");
                let action = if v["action"] == "move" {
                    format!("Move to {}", field(v, "target_folder"))
                } else {
                    string(v, "action")
                };
                let title = if field(v, "name").is_empty() {
                    field(v, "match_value")
                } else {
                    field(v, "name")
                };
                let rule_title = title.to_owned();
                let mut row_el = list_row(i, 65.)
                    .child(setting(
                        title,
                        format!(
                            "{}   ·   {}   ·   {action}",
                            field(v, "match_field"),
                            field(v, "match_value")
                        ),
                    ))
                    .child(if v["enabled"] == true {
                        pref_status("Active", GREEN)
                    } else {
                        pref_status("Paused", MUTED)
                    });
                if valid(&id) {
                    row_el = row_el.child(
                        link(("delete-mail-rule", i), "Remove…", cx, move |s, _, cx| {
                            s.ask(
                                format!("Remove triage rule “{rule_title}”?"),
                                Method::DELETE,
                                format!("mail/rules/{id}"),
                                None,
                                cx,
                            )
                        })
                        .text_color(rgb(RED)),
                    );
                }
                group = group.child(row_el);
            }
            if rules.is_empty() {
                group = group.child(pref_row().child(meta("No triage rules.")))
            }
            return d.child(heading("Triage rules", add_rule)).child(group);
        }
        if self.pref_tab() == 0 || mailboxes.is_empty() {
            let configure = link("mail-setup", "+  Configure mailbox…", cx, |s, w, cx| {
                s.configure_mailbox(Value::Null, w, cx)
            })
            .disabled(self.saving_setting("Mail account"));
            let mut group = pref_group();
            for (i, a) in mailboxes.iter().enumerate() {
                let id = string(a, "id");
                let selected = account.is_some_and(|m| m["id"] == a["id"]);
                let first = a["id"] == primary["id"];
                let provider = match field(a, "provider") {
                    "icloud" => "iCloud Mail",
                    "gmail_oauth" => "Gmail",
                    "fastmail" => "Fastmail",
                    "jmap" => "JMAP",
                    "imap" | "" => "IMAP",
                    s => s,
                };
                let mut hint = if first {
                    format!("Primary   ·   {provider}")
                } else {
                    provider.into()
                };
                if first {
                    let count = n(primary, "pending_triage_count");
                    hint.push_str(&if count > 0 {
                        format!("   ·   {count} pending")
                    } else {
                        "   ·   No pending messages".into()
                    });
                }
                let test = if first {
                    link("mail-test", "Test connection", cx, |s, w, cx| {
                        s.hub_write(Method::POST, "mail/account/test".into(), None, w, cx)
                    })
                } else {
                    let path = format!("mail/accounts/{id}/sync");
                    link(("mail-sync", i), "Sync mailbox", cx, move |s, w, cx| {
                        s.hub_write(Method::POST, path.clone(), None, w, cx)
                    })
                    .disabled(!valid(&id))
                };
                let state = if a["enabled"] != true {
                    pref_status("Paused", MUTED)
                } else if a["dry_run"] != false {
                    pref_status("Dry run", hig::ORANGE)
                } else {
                    pref_status("Live", GREEN)
                };
                group = group.child(
                    list_row(i, 67.)
                        .when(selected, |r| r.border_l_2().border_color(rgb(BLUE)))
                        .child(
                            detail(Glyph::Mail, field(a, "email"), hint)
                                .id(("mailbox", i))
                                .cursor_pointer()
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.hub.tools.prefs.integrations.mailbox = Some(id.clone());
                                    cx.notify()
                                })),
                        )
                        .child(state.w(rems(10.)))
                        .child(pref_button(test)),
                );
            }
            if mailboxes.is_empty() {
                group = group.child(
                    pref_row().child(meta("Configure a mailbox to review incoming messages.")),
                )
            }
            d = d.child(
                stack()
                    .gap_2()
                    .child(heading("Mailboxes", configure))
                    .child(group),
            );
        }
        let Some(a) = account else { return d };
        let enabled = if a["enabled"] == true {
            "Pause Mail Butler…"
        } else {
            "Enable Mail Butler…"
        };
        let primary_selected = a["id"] == primary["id"];
        let count = n(primary, "pending_triage_count");
        let review = if primary_selected && count > 0 {
            format!("Review {count} messages")
        } else {
            "Review triage".into()
        };
        let review = link("triage", review, cx, |s, w, cx| s.hub_open("/mail", w, cx));
        let dry = a["dry_run"] != false;
        let mut delivery = stack().gap_3().child(heading(
            string(a, "email"),
            mailbox_change(a, "enabled", enabled, cx),
        ));
        if dry {
            delivery = delivery.child(caution_banner(
                "Dry run is on",
                "Review suggested actions first. This mailbox stays unchanged.",
                Glyph::Eye,
                review,
            ))
        } else {
            delivery = delivery.child(
                pref_row()
                    .child(setting(
                        "Live delivery",
                        "Triage actions are applied when Mail Butler is enabled.",
                    ))
                    .child(review),
            )
        }
        let segment = row()
            .gap_1()
            .bg(rgb(hig::SUNKEN))
            .rounded_md()
            .p_1()
            .child(if dry {
                tab("dry", "Dry run", true)
            } else {
                mailbox_change(a, "dry_run", "Dry run", cx)
            })
            .child(if !dry {
                tab("live", "Live", true)
            } else {
                mailbox_change(a, "dry_run", "Live…", cx)
            });
        let mut group = pref_group().child(
            list_row(0, 65.)
                .child(setting(
                    "Delivery mode",
                    "Switching to Live applies triage actions to incoming mail.",
                ))
                .child(segment),
        );
        if primary_selected {
            let active = rules.iter().filter(|v| v["enabled"] == true).count();
            group = group.child(
                list_row(1, 65.)
                    .child(setting(
                        "Rules for this mailbox",
                        format!(
                            "{active} active rules   ·   Last checked {}",
                            stamp(field(a, "last_synced_at"))
                        ),
                    ))
                    .child(
                        link("review-rules", "Review rules   ›", cx, |s, _, cx| {
                            s.set_pref_tab(1, cx)
                        })
                        .text_color(rgb(BLUE)),
                    ),
            );
        }
        if self.pref_tab() == 2 {
            let old = a.clone();
            let rm_id = string(a, "id");
            let rm_email = string(a, "email");
            group = group.child(
                list_row(1, 65.)
                    .child(setting("Mailbox settings", string(a, "imap_host")))
                    .child(
                        row()
                            .gap_2()
                            .child(pref_button(link(
                                "mail-sync-contacts",
                                "Sync contacts",
                                cx,
                                |s, w, cx| {
                                    s.hub_write(
                                        Method::POST,
                                        "mail/contacts/sync".into(),
                                        None,
                                        w,
                                        cx,
                                    )
                                },
                            )))
                            .child(pref_button(link(
                                "mail-edit",
                                "Edit mailbox…",
                                cx,
                                move |s, w, cx| s.configure_mailbox(old.clone(), w, cx),
                            )))
                            .when(valid(&rm_id), |r| {
                                r.child(
                                    link("mail-remove", "Remove…", cx, move |s, _, cx| {
                                        s.ask(
                                            format!(
                                                "Remove mailbox {rm_email}? Local rules remain."
                                            ),
                                            Method::DELETE,
                                            format!("mail/accounts/{rm_id}"),
                                            None,
                                            cx,
                                        )
                                    })
                                    .text_color(rgb(RED)),
                                )
                            }),
                    ),
            );
        }
        d.child(delivery.child(group))
    }
}

#[cfg(test)]
#[test]
fn provider_summary_counts_only_people_using_that_harness() {
    let people = json!([
        {"name":"Judy","default_harness":"codex"},
        {"name":"Sam","default_harness":"claude-code"},
        {"name":"Noah","default_harness":"codex"},
        {"name":"Alex"}
    ]);
    let people = people.as_array().unwrap();
    assert_eq!(
        usage(people, "codex").as_deref(),
        Some("Used by Judy and 1 other persona")
    );
    assert_eq!(usage(people, "claude-code").as_deref(), Some("Used by Sam"));
    assert_eq!(usage(people, "antigravity"), None);
    assert_eq!(usage(people, ""), None);
}
