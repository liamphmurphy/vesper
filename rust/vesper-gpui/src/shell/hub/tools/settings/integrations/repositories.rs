use super::*;

fn display_repo(url: &str) -> String {
    url.trim_end_matches('/')
        .trim_end_matches(".git")
        .trim_start_matches("https://github.com/")
        .trim_start_matches("git@github.com:")
        .replace('/', " / ")
}

fn policy_body(repo: &str, policy: Option<&Value>, field: &str, value: &str) -> Option<Value> {
    // PUT always replaces auto_push. Only an absent entry in a complete list implies false.
    let automatic = match policy {
        None => false,
        Some(v) => v["auto_push"].as_bool()?,
    };
    match field {
        "push" => Some(json!({"repository":repo,"auto_push":value=="auto"})),
        "storage" => Some(json!({"repository":repo,"auto_push":automatic,"gate_storage":value})),
        _ => None,
    }
}

impl Workspace {
    fn repo_choice(&self, repo: &str, policy: Option<&Value>, push: bool, cx: &Cx) -> AnyElement {
        let automatic = policy.is_some_and(|v| v["auto_push"] == true);
        let storage = policy.map(|v| field(v, "gate_storage")).unwrap_or_default();
        let (key, label, selected, options) = if push {
            (
                "push",
                "Push permission",
                if automatic { "auto" } else { "ask" },
                vec![("ask", "Ask before push"), ("auto", "Automatic")],
            )
        } else {
            (
                "storage",
                "Gate storage",
                match storage {
                    "repo" => "repo",
                    "vesper" | "internal" => "vesper",
                    _ => "unset",
                },
                vec![
                    ("unset", "Ask first"),
                    ("repo", "In repository"),
                    ("vesper", "In Vesper"),
                ],
            )
        };
        let name = repo.to_owned();
        let disabled =
            self.saving_setting("Policies") || policy.is_some_and(|p| !p["auto_push"].is_boolean());
        let policy = policy.cloned();
        models::picker(
            format!("{key}-{repo}"),
            label.into(),
            selected,
            options
                .iter()
                .map(|(k, v)| ((*k).into(), (*v).into()))
                .collect(),
            disabled,
            cx,
            move |s, value, _, cx| {
                if s.saving_setting("Policies") || !s.hub.data("Policies")["policies"].is_array() {
                    return;
                }
                let current = s
                    .hub
                    .rows("Policies", "policies")
                    .iter()
                    .find(|p| p["repository"] == name);
                if current != policy.as_ref() {
                    return;
                }
                let Some(data) = policy_body(&name, current, key, &value) else {
                    return;
                };
                let Some((_, title)) = options.iter().find(|(k, _)| *k == value) else {
                    return;
                };
                s.ask(
                    format!("Set {label} to “{title}” for {name}?"),
                    Method::PUT,
                    "repository-push-policies".into(),
                    Some(data),
                    cx,
                )
            },
        )
    }

    pub(super) fn repository_settings(&self, cx: &Cx) -> Div {
        let policies = self.hub.rows("Policies", "policies");
        let mut repos = self
            .hub
            .data("Repositories")
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| {
                let url = field(r, "url");
                if url.is_empty() {
                    return None;
                }
                Some((
                    url,
                    policies.iter().find(|p| p["repository"] == url),
                    field(r, "default_branch"),
                ))
            })
            .collect::<Vec<_>>();
        for p in policies {
            let url = field(p, "repository");
            if !url.is_empty() && !repos.iter().any(|(u, _, _)| *u == url) {
                repos.push((url, Some(p), ""))
            }
        }
        let mut d = pref_body().child(self.pref_tabs(
            &[
                &format!("Repositories   {}", repos.len()),
                "GitHub sources",
                "Gate presets",
            ],
            cx,
        ));
        let add = pref_button(link("add-source", "+  Add source…", cx, |s, w, cx| {
            const OWNER: &str = "Owner or owner/repository";
            s.form(
                "Add GitHub source",
                "Add",
                vec![item(OWNER, "")],
                w,
                cx,
                |s, v, w, cx| {
                    let name = required(&v[OWNER])?;
                    let kind = if name.contains('/') && !name.ends_with("/*") {
                        "repository"
                    } else {
                        "organization"
                    };
                    s.hub_write(
                        Method::PUT,
                        "repositories/sources".into(),
                        Some(json!({"kind":kind,"name":name})),
                        w,
                        cx,
                    );
                    Ok(())
                },
            )
        }));
        if self.pref_tab() == 1 {
            let mut group = pref_group();
            let sources = self.hub.data("Sources").as_array();
            for (i, v) in sources.into_iter().flatten().enumerate() {
                let data = v.clone();
                let name = string(v, "name");
                group = group.child(
                    list_row(i, 67.)
                        .child(detail(
                            Glyph::GitBranch,
                            &name,
                            if v["kind"] == "organization" {
                                "All owner repositories"
                            } else {
                                "Repository"
                            },
                        ))
                        .child(
                            link(("remove-source", i), "Remove…", cx, move |s, _, cx| {
                                s.ask(
                                    format!("Remove {name} from repository sources?"),
                                    Method::DELETE,
                                    "repositories/sources".into(),
                                    Some(data.clone()),
                                    cx,
                                )
                            })
                            .text_color(rgb(RED)),
                        ),
                );
            }
            if sources.is_none_or(|v| v.is_empty()) {
                group = group.child(pref_row().child(meta("No GitHub sources added.")))
            }
            return d.child(heading("GitHub sources", add)).child(group);
        }
        if self.pref_tab() == 2 {
            let mut group = pref_group();
            let mut shown = 0;
            for p in policies {
                if let Some(config) = p["gate_config"].as_object() {
                    let name = display_repo(field(p, "repository"));
                    group = group.child(list_row(shown, 67.).child(detail(
                        Glyph::ShieldCheck,
                        &name,
                        config.keys().cloned().collect::<Vec<_>>().join(", "),
                    )));
                    shown += 1;
                }
            }
            if shown == 0 {
                group = group
                    .child(pref_row().child(meta("No repository gate overrides saved in Vesper.")))
            }
            return d.child(pref_header("Gate presets")).child(group);
        }
        d = d.child(
            row()
                .flex_wrap()
                .child(self.pref_filter(cx).flex_1().max_w(px(515.)))
                .child(div().flex_1())
                .child(add),
        );
        if !self.hub.data("Policies")["policies"].is_array() {
            return d.child(pref_hint(
                "Push permissions unavailable. Refresh before changing repository policies.",
                hig::ORANGE,
            ));
        }
        let selected = &self.hub.tools.prefs.integrations.repository;
        let mut detail_panel = None;
        let mut group = pref_group();
        let mut shown = 0;
        for (i, (url, policy, branch)) in repos.into_iter().enumerate() {
            let name = display_repo(url);
            if !self.matches_setting(url, cx) && !self.matches_setting(&name, cx) {
                continue;
            }
            let active = selected.as_deref().map_or(shown == 0, |v| v == url);
            let owner = name.split(" / ").next().unwrap_or_default();
            let kind = match self
                .hub
                .rows("Presets", "owners")
                .iter()
                .find(|o| field(o, "login").eq_ignore_ascii_case(owner))
            {
                Some(o) if o["organization"] == true => "Organization",
                Some(_) => "Personal",
                None => "GitHub",
            };
            let hint = if branch.is_empty() {
                kind.into()
            } else {
                format!("{kind}   ·   {branch}")
            };
            let target = if active {
                String::new()
            } else {
                url.to_owned()
            };
            let arrow = link(("policy", i), "", cx, move |s, _, _| {
                s.hub.tools.prefs.integrations.repository = Some(target.clone())
            })
            .icon(if active {
                Glyph::ChevronDown
            } else {
                Glyph::ChevronRight
            })
            .accessibility_label(format!("Review policy for {name}"));
            group = group.child(
                list_row(shown, 69.)
                    .when(active, |r| r.border_l_2().border_color(rgb(BLUE)))
                    .child(detail(Glyph::GitBranch, &name, hint))
                    .child(
                        div()
                            .w(rems(15.5))
                            .child(self.repo_choice(url, policy, true, cx)),
                    )
                    .child(
                        div()
                            .w(rems(11.5))
                            .child(self.repo_choice(url, policy, false, cx)),
                    )
                    .child(arrow),
            );
            shown += 1;
            if active {
                let hint = if policy.is_some_and(|p| p["auto_push"] == true) {
                    "Vesper can push commits to this repository automatically."
                } else {
                    "Vesper will ask before pushing commits to this repository."
                };
                let protections = if branch.is_empty() {
                    "GitHub branch protections still apply.".into()
                } else {
                    format!(
                        "The default branch is {branch}. GitHub branch protections still apply."
                    )
                };
                let repo_url = url.to_owned();
                let current_policy = policy.cloned();
                let edit_gates = link(
                    "edit-repo-gates",
                    "Edit gate rules…",
                    cx,
                    move |s, w, cx| {
                        let repo_url = repo_url.clone();
                        let current_policy = current_policy.clone();
                        let existing_cfg = current_policy
                            .as_ref()
                            .and_then(|p| p.get("gate_config"))
                            .filter(|v| v.is_object())
                            .and_then(|v| serde_json::to_string_pretty(v).ok())
                            .unwrap_or_else(|| "{}".into());
                        let host_sandbox = current_policy
                            .as_ref()
                            .is_some_and(|p| p["allow_host_mac_sandbox"] == true);
                        s.form(
                            format!("Gate rules · {}", display_repo(&repo_url)),
                            "Save",
                            vec![
                                area("Gate config JSON", existing_cfg),
                                item(
                                    "Allow host Mac sandbox · yes or no",
                                    if host_sandbox { "yes" } else { "no" },
                                ),
                            ],
                            w,
                            cx,
                            move |s, f, w, cx| {
                                let cfg: Value = serde_json::from_str(&f["Gate config JSON"])
                                    .map_err(|_| "Enter valid JSON for gate config.".to_owned())?;
                                if !cfg.is_object() {
                                    return Err("Gate config must be a JSON object.".into());
                                }
                                let allow_host = match f["Allow host Mac sandbox · yes or no"]
                                    .trim()
                                    .to_lowercase()
                                    .as_str()
                                {
                                    "yes" => true,
                                    "no" => false,
                                    _ => return Err("Enter yes or no.".into()),
                                };
                                let auto_push = current_policy
                                    .as_ref()
                                    .is_some_and(|p| p["auto_push"] == true);
                                let storage = current_policy
                                    .as_ref()
                                    .and_then(|p| p["gate_storage"].as_str())
                                    .filter(|s| matches!(*s, "unset" | "repo" | "vesper"))
                                    .unwrap_or("vesper");
                                s.hub_write(
                                    Method::PUT,
                                    "repository-push-policies".into(),
                                    Some(json!({
                                        "repository": repo_url,
                                        "auto_push": auto_push,
                                        "gate_storage": storage,
                                        "gate_config": cfg,
                                        "allow_host_mac_sandbox": allow_host,
                                    })),
                                    w,
                                    cx,
                                );
                                Ok(())
                            },
                        )
                    },
                )
                .text_color(rgb(BLUE));
                detail_panel = Some(
                    stack().gap_2().child(pref_header(name)).child(
                        pref_group()
                            .child(
                                pref_row()
                                    .child(detail(
                                        Glyph::ShieldCheck,
                                        "Push permission applies to every branch",
                                        hint,
                                    ))
                                    .child(pref_button(edit_gates)),
                            )
                            .child(meta(protections).pl(px(50.)).pb_4()),
                    ),
                );
            }
        }
        if shown == 0 {
            group = group.child(pref_row().child(meta(
                "No matching repositories. Add a source or clear the filter.",
            )))
        }
        d.child(
            stack()
                .gap_2()
                .when(self.roomy(cx), |s| {
                    s.child(
                        row()
                            .px_5()
                            .child(meta("Owner / repository").flex_1())
                            .child(meta("Push permission").w(rems(15.5)))
                            .child(meta("Gate storage").w(rems(14.))),
                    )
                })
                .child(group),
        )
        .children(detail_panel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gate_storage_preserves_auto_push_and_does_not_replace_gate_config() {
        let policy = json!({"auto_push":true,"gate_config":{"checks":[]}});
        assert_eq!(
            policy_body("owner/repo", Some(&policy), "storage", "vesper"),
            Some(json!({"repository":"owner/repo","auto_push":true,"gate_storage":"vesper"}))
        );
        assert_eq!(
            policy_body("owner/repo", Some(&json!({})), "storage", "repo"),
            None
        );
    }
    #[test]
    fn repository_names_retain_the_owner() {
        assert_eq!(
            display_repo("https://github.com/org/desktop.git"),
            "org / desktop"
        );
        assert_eq!(
            display_repo("git@github.com:me/desktop.git"),
            "me / desktop"
        );
    }
}
