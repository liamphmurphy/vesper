use super::*;

const CHECKS: [(&str, &str); 10] = [
    ("pr_contract", "PR contract"),
    ("clean_worktree", "Clean worktree"),
    ("no_secrets_and_patterns", "Secrets & patterns"),
    ("diff_budget", "Diff budget"),
    ("test_paired", "Test-paired changes"),
    ("build", "Build"),
    ("lint", "Lint & format"),
    ("tests", "Tests"),
    ("codegen_sync", "Codegen & lockfiles"),
    ("no_unwired_exports", "No unwired exports"),
];

pub(in crate::shell) fn preset(name: &str) -> Value {
    let strict = name == "strict";
    let enabled = match name {
        "fast" => 3,
        "standard" => 8,
        "strict" => 10,
        _ => 0,
    };
    let mut policy = json!({
        "preset":name,"required_sections":["Problem","Change","Verification","Risk"],
        "max_title_length":72,"max_changed_lines":if strict{400}else{600},
        "max_changed_files":if strict{12}else{15},"draft_exempt":true,
        "block_auto_push":true,"require_override":true,"run_mode":"always",
        "auto_remediate":true,"max_remediation_attempts":2
    });
    for (i, (key, _)) in CHECKS.iter().enumerate() {
        policy[*key] = json!(i < enabled)
    }
    policy
}

fn detect(policy: &Value) -> &'static str {
    if !CHECKS.iter().any(|(k, _)| policy[*k] == true) {
        return "off";
    }
    for name in ["fast", "standard", "strict"] {
        let base = preset(name);
        if base
            .as_object()
            .unwrap()
            .iter()
            .all(|(k, v)| match k.as_str() {
                "preset" | "run_mode" => true,
                "max_changed_lines" | "max_changed_files" if name == "fast" => true,
                "required_sections" => joined(policy, k).eq_ignore_ascii_case(&joined(&base, k)),
                _ => policy[k.as_str()] == *v,
            })
        {
            return name;
        }
    }
    "custom"
}

fn joined(value: &Value, key: &str) -> String {
    list(value, key)
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

pub(in crate::shell) fn policy_for(space: &Value) -> Value {
    let raw = &space["pr_gates"];
    let mut policy = preset(s(raw, "preset"));
    if let Some(fields) = raw.as_object() {
        for (k, v) in fields {
            if !v.is_null() && !(k == "required_sections" && list(raw, k).is_empty()) {
                policy[k.as_str()] = v.clone();
            }
        }
    }
    policy["preset"] = json!(detect(&policy));
    policy
}

fn edited_policy(mut policy: Value, text: &str) -> Value {
    if text != joined(&policy, "required_sections") {
        let mut seen = BTreeSet::new();
        let names: Vec<_> = text
            .split([',', '\n'])
            .map(str::trim)
            .filter(|s| !s.is_empty() && seen.insert(s.to_lowercase()))
            .collect();
        policy["required_sections"] = if names.is_empty() {
            preset("off")["required_sections"].clone()
        } else {
            json!(names)
        };
    }
    policy["preset"] = json!(detect(&policy));
    policy
}

fn packages(text: &str) -> std::result::Result<Value, &'static str> {
    let mut names = BTreeSet::new();
    for raw in text
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
    {
        let name = raw.strip_prefix("nixpkgs#").unwrap_or(raw);
        if name.is_empty()
            || name.len() > 128
            || name.starts_with('-')
            || name.contains("..")
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'.' | b'-'))
        {
            return Err("Use valid Nix package names separated by spaces or commas.");
        }
        names.insert(name);
    }
    if names.len() > 64 {
        return Err("Use up to 64 Nix packages per space.");
    }
    Ok(json!({"nix_packages":names}))
}

const RESOURCES: [(&str, &str, &str, i64, i64, i64, i64); 7] = [
    (
        "desktop_overlay_gb",
        "Desktop VM overlay",
        "GiB",
        4,
        1,
        64,
        4,
    ),
    (
        "generated_media_quota_gb",
        "Space media quota",
        "GiB",
        1,
        1,
        25,
        1,
    ),
    (
        "space_storage_mb",
        "Space sources",
        "MiB",
        100,
        10,
        2048,
        100,
    ),
    ("outbox_max_files", "Outbox files / turn", "", 8, 1, 64, 4),
    (
        "outbox_max_file_mb",
        "Outbox file size",
        "MiB",
        20,
        1,
        100,
        10,
    ),
    ("audio_max_output_mb", "Audio output", "MiB", 25, 1, 150, 25),
    (
        "max_host_bundle_mb",
        "Host push bundle",
        "MiB",
        256,
        16,
        1024,
        128,
    ),
];

pub(in crate::shell) fn resources_for(space: &Value) -> Value {
    let mut out = serde_json::Map::new();
    if let Some(obj) = space["resource_overrides"].as_object() {
        for &(key, _, _, _, min, max, _) in &RESOURCES {
            if let Some(n) = obj.get(key).and_then(Value::as_i64) {
                out.insert(key.into(), json!(n.clamp(min, max)));
            }
        }
    }
    Value::Object(out)
}

pub(super) struct Advanced {
    policy: Value,
    resources: Value,
    sections: Entity<InputState>,
    packages: Entity<InputState>,
    customize: bool,
    customize_resources: bool,
    nodes: Option<std::result::Result<Value, &'static str>>,
}

impl Advanced {
    pub(super) fn new(space: &Value, w: &mut Window, cx: &mut Cx) -> Self {
        let policy = policy_for(space);
        let resources = resources_for(space);
        let customize_resources = resources.as_object().is_some_and(|m| !m.is_empty());
        Self {
            sections: input(
                "Required sections",
                &joined(&policy, "required_sections"),
                w,
                cx,
            ),
            packages: input(
                "Nix packages, separated by commas",
                &joined(&space["vm_deps"], "nix_packages"),
                w,
                cx,
            ),
            customize: policy["preset"] == "custom",
            customize_resources,
            policy,
            resources,
            nodes: None,
        }
    }

    fn current_policy(&self, cx: &Cx) -> Value {
        edited_policy(self.policy.clone(), &self.sections.read(cx).value())
    }

    pub(super) fn apply(
        &self,
        space: &Value,
        options: &mut Value,
        cx: &Cx,
    ) -> std::result::Result<(), &'static str> {
        let text = self.packages.read(cx).value();
        if *text != joined(&space["vm_deps"], "nix_packages") {
            options["vm_deps"] = packages(&text)?;
        }
        let policy = self.current_policy(cx);
        if policy != policy_for(space) {
            let names = list(&policy, "required_sections");
            if names.len() > 12
                || names
                    .iter()
                    .any(|name| name.as_str().is_some_and(|s| s.len() > 60))
            {
                return Err("Use up to 12 PR sections, each at most 60 bytes.");
            }
            options["pr_gates"] = policy;
        }
        if self.resources != resources_for(space) {
            options["resource_overrides"] = self.resources.clone();
        }
        Ok(())
    }

    fn control(
        &self,
        key: &'static str,
        value: Value,
        label: String,
        on: bool,
        cx: &mut Cx,
    ) -> Button {
        selected(
            button(
                format!("gate-{key}-{value}"),
                label,
                cx,
                move |this, w, cx| {
                    if let Some(a) = this
                        .space_view
                        .form
                        .as_mut()
                        .and_then(|f| f.advanced.as_mut())
                    {
                        match key {
                            "customize" => a.customize = !a.customize,
                            "preset" => {
                                a.policy = preset(value.as_str().unwrap());
                                a.sections.update(cx, |state, cx| {
                                    state.set_value(joined(&a.policy, "required_sections"), w, cx)
                                });
                            }
                            _ => a.policy[key] = value.clone(),
                        }
                        cx.notify()
                    }
                },
            ),
            on,
        )
    }

    fn stepper(
        &self,
        key: &'static str,
        label: &str,
        range: (i64, i64, i64),
        busy: bool,
        cx: &mut Cx,
    ) -> Div {
        let (min, max, step) = range;
        let n = num(&self.policy, key);
        line()
            .child(hint(format!("{label}  {n}")))
            .child(
                self.control(key, json!((n - step).max(min)), "−".into(), false, cx)
                    .disabled(busy || n <= min),
            )
            .child(
                self.control(key, json!((n + step).min(max)), "+".into(), false, cx)
                    .disabled(busy || n >= max),
            )
    }

    fn gates(&self, busy: bool, cx: &mut Cx) -> Div {
        let current = self.current_policy(cx);
        let mut choices = line();
        for (key, label) in [
            ("off", "Off"),
            ("fast", "Fast"),
            ("standard", "Standard"),
            ("strict", "Strict"),
        ] {
            choices = choices.child(
                self.control(
                    "preset",
                    json!(key),
                    label.into(),
                    current["preset"] == key,
                    cx,
                )
                .disabled(busy),
            );
        }
        choices = choices.child(
            self.control(
                "customize",
                Value::Null,
                "Customize".into(),
                self.customize,
                cx,
            )
            .disabled(busy),
        );
        let enabled: Vec<_> = CHECKS
            .iter()
            .filter_map(|(key, label)| (current[*key] == true).then_some(*label))
            .collect();
        let mut body = stack()
            .child(heading("PR quality gates"))
            .child(hint(
                "These are the minimum checks for every persona in this space.",
            ))
            .child(choices);
        if enabled.is_empty() {
            body = body.child(hint("No space gates enabled."))
        } else {
            body = body.child(hint(format!(
                "{}  ·  {}",
                s(&current, "preset"),
                enabled.join(", ")
            )))
        }
        if !self.customize {
            return body;
        }
        let toggle = |key: &'static str, label: &str, cx: &mut Cx| {
            let on = if key == "run_mode" {
                current[key] == "ask"
            } else {
                current[key] == true
            };
            let value = if key == "run_mode" {
                json!(if on { "always" } else { "ask" })
            } else {
                json!(!on)
            };
            self.control(key, value, label.to_owned(), on, cx)
                .icon(hig::icon(
                    if on {
                        gpui_kit_assets::IconName::SquareCheck
                    } else {
                        gpui_kit_assets::IconName::Square
                    },
                    if on { hig::BLUE } else { MUTED },
                    14.,
                ))
                .disabled(busy)
        };
        for (title, checks) in [
            ("Pull request", &CHECKS[..5]),
            ("Independent runner verification", &CHECKS[5..]),
        ] {
            let mut row = line();
            for &(key, label) in checks {
                row = row.child(toggle(key, label, cx))
            }
            body = body.child(hint(title)).child(row);
        }
        if current["pr_contract"] == true {
            body = body
                .child(self.stepper(
                    "max_title_length",
                    "Max title length",
                    (20, 200, 4),
                    busy,
                    cx,
                ))
                .child(hint("Required sections, separated by commas"))
                .child(Input::new(&self.sections).disabled(busy));
        }
        if current["diff_budget"] == true {
            body = body.child(
                line()
                    .child(self.stepper(
                        "max_changed_lines",
                        "Max lines",
                        (20, 20000, 50),
                        busy,
                        cx,
                    ))
                    .child(self.stepper("max_changed_files", "Max files", (1, 500, 1), busy, cx)),
            );
        }
        if !enabled.is_empty() {
            let mut row = line();
            for (key, label) in [
                ("draft_exempt", "Exempt drafts from body, budget and tests"),
                ("block_auto_push", "Block auto-push on failure"),
                ("require_override", "Require human override"),
                ("run_mode", "Ask before running"),
                ("auto_remediate", "Auto-remediate failures"),
            ] {
                row = row.child(toggle(key, label, cx))
            }
            body = body.child(hint("Enforcement")).child(row);
            if current["auto_remediate"] == true {
                body = body.child(self.stepper(
                    "max_remediation_attempts",
                    "Max attempts",
                    (1, 5, 1),
                    busy,
                    cx,
                ));
            }
        }
        body
    }

    fn resource_control(
        &self,
        key: &'static str,
        next: Option<i64>,
        label: String,
        on: bool,
        cx: &mut Cx,
    ) -> Button {
        let suffix = next.map_or_else(|| "default".into(), |v| v.to_string());
        selected(
            button(
                format!("res-{key}-{suffix}"),
                label,
                cx,
                move |this, _, cx| {
                    if let Some(a) = this
                        .space_view
                        .form
                        .as_mut()
                        .and_then(|f| f.advanced.as_mut())
                    {
                        if let Some(map) = a.resources.as_object_mut() {
                            match next {
                                Some(v) => {
                                    map.insert(key.into(), json!(v));
                                }
                                None => {
                                    map.remove(key);
                                }
                            }
                        }
                        cx.notify()
                    }
                },
            ),
            on,
        )
    }

    fn resources_section(&self, busy: bool, cx: &mut Cx) -> Div {
        let active: Vec<String> = RESOURCES
            .iter()
            .filter_map(|&(key, label, unit, _, _, _, _)| {
                let n = self.resources.get(key)?.as_i64()?;
                Some(if unit.is_empty() {
                    format!("{label} {n}")
                } else {
                    format!("{label} {n} {unit}")
                })
            })
            .collect();
        let toggle = selected(
            button(
                "res-customize",
                if self.customize_resources {
                    "Hide overrides"
                } else {
                    "Customize"
                },
                cx,
                |this, _, cx| {
                    if let Some(a) = this
                        .space_view
                        .form
                        .as_mut()
                        .and_then(|f| f.advanced.as_mut())
                    {
                        a.customize_resources = !a.customize_resources;
                        cx.notify()
                    }
                },
            ),
            self.customize_resources,
        )
        .disabled(busy);
        let mut header = line().child(toggle);
        if !active.is_empty() {
            header = header.child(
                crate::shell::style::danger_action("res-reset-all", "Reset defaults")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(a) = this
                            .space_view
                            .form
                            .as_mut()
                            .and_then(|f| f.advanced.as_mut())
                        {
                            a.resources = json!({});
                            cx.notify()
                        }
                    })),
            );
        }
        let mut body = stack()
            .child(heading("Resources & storage"))
            .child(hint(
                "Raise desktop overlay, media quota, outbox, audio or push bundle caps for asset-heavy spaces.",
            ))
            .child(header);
        if active.is_empty() {
            body = body.child(hint("Using server defaults."));
        } else {
            body = body.child(hint(active.join("  ·  ")));
        }
        if !self.customize_resources {
            return body;
        }
        for &(key, label, unit, def, min, max, step) in &RESOURCES {
            let current = self.resources.get(key).and_then(Value::as_i64);
            let value = current.unwrap_or(def);
            let readout = if unit.is_empty() {
                format!("{label}  {value}")
            } else {
                format!("{label}  {value} {unit}")
            };
            let tag = if current.is_some() {
                readout
            } else {
                format!("{readout} (default)")
            };
            body = body.child(
                line()
                    .child(hint(tag))
                    .child(
                        self.resource_control(
                            key,
                            Some((value - step).max(min)),
                            "−".into(),
                            false,
                            cx,
                        )
                        .disabled(busy || value <= min),
                    )
                    .child(
                        self.resource_control(
                            key,
                            Some((value + step).min(max)),
                            "+".into(),
                            false,
                            cx,
                        )
                        .disabled(busy || value >= max),
                    )
                    .child(
                        self.resource_control(key, None, "Default".into(), current.is_none(), cx)
                            .disabled(busy || current.is_none()),
                    ),
            );
        }
        body
    }

    pub(super) fn view(&self, options: &Value, busy: bool, cx: &mut Cx) -> Div {
        let locked = options["host_locked"] == true;
        let pick = |key: &'static str, value: &str, label: String, cx: &mut Cx| {
            let on = options[key] == value;
            let value = value.to_owned();
            selected(
                button(
                    format!("execution-{key}-{value}"),
                    label,
                    cx,
                    move |this, _, cx| {
                        if let Some(f) = &mut this.space_view.form
                            && f.options["host_locked"] != true
                        {
                            f.options[key] = json!(value);
                            cx.notify()
                        }
                    },
                ),
                on,
            )
            .when(locked, |b| b.tooltip("Locked to MicroVM by space policy"))
            .disabled(busy || locked)
        };
        let mut hosts = line().child(pick("host_node_id", "", "Any online host".into(), cx));
        let selected_id = s(options, "host_node_id");
        let mut found = selected_id.is_empty();
        match &self.nodes {
            None => hosts = hosts.child(hint("Loading machines…")),
            Some(Err(e)) => {
                hosts = hosts.child(hint(*e)).child(
                    button("retry-nodes", "Retry", cx, |this, w, cx| {
                        this.read_host_nodes(w, cx)
                    })
                    .disabled(busy),
                )
            }
            Some(Ok(data)) => {
                if list(data, "nodes").is_empty() {
                    hosts = hosts.child(hint("No host machines enrolled."))
                }
                for n in list(data, "nodes") {
                    let id = s(n, "id");
                    found |= id == selected_id;
                    hosts = hosts.child(pick(
                        "host_node_id",
                        id,
                        format!(
                            "{} · {}",
                            s(n, "name"),
                            if n["online"] == true {
                                "Online"
                            } else {
                                "Offline"
                            }
                        ),
                        cx,
                    ));
                }
            }
        }
        if !found {
            hosts = hosts.child(hint(format!("Selected machine · {selected_id}")))
        }
        let backend = line()
            .child(pick("default_backend", "microvm", "microVM".into(), cx))
            .child(pick("default_backend", "host", "Host".into(), cx))
            .child(pick("default_backend", "contained", "Sandboxed".into(), cx));
        let approvals = line()
            .child(hint("Host tool approvals"))
            .child(pick(
                "host_approval_mode",
                "prompt",
                "Ask before changes".into(),
                cx,
            ))
            .child(pick("host_approval_mode", "auto", "Auto".into(), cx))
            .child(pick("host_approval_mode", "yolo", "Allow all".into(), cx));
        let lock = button(
            "host-lock",
            "Never allow host in this space",
            cx,
            move |this, _, cx| {
                if let Some(f) = &mut this.space_view.form {
                    f.options["host_locked"] = json!(!locked);
                    if !locked {
                        f.options["default_backend"] = json!("microvm")
                    }
                    cx.notify()
                }
            },
        )
        .icon(hig::icon(
            if locked {
                gpui_kit_assets::IconName::SquareCheck
            } else {
                gpui_kit_assets::IconName::Square
            },
            if locked { hig::BLUE } else { MUTED },
            14.,
        ));
        stack().child(heading("Execution"))
            .child(hint("Default backend for chats"))
            .child(backend)
            .child(hint("Host runs directly on the machine. Sandboxed limits access to the workspace and toolchains."))
            .child(hint("Host machine")).child(hosts)
            .child(approvals)
            .child(line().child(selected(lock,locked).disabled(busy)))
            .child(hint("Locking moves host chats to a microVM on their next turn and prevents switching back."))
            .child(hint("Nix packages installed in every microVM in this space"))
            .child(Input::new(&self.packages).disabled(busy))
            .child(self.resources_section(busy, cx))
            .child(self.gates(busy,cx))
    }
}

impl Workspace {
    pub(super) fn read_host_nodes(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(f) = self.space_view.form.as_mut() else {
            return;
        };
        let Some(a) = &mut f.advanced else { return };
        a.nodes = None;
        let form_id = f.title.entity_id();
        self.request(
            Method::GET,
            format!("{API}/execution/host-nodes"),
            None,
            w,
            cx,
            move |this, result, _, cx| {
                if let Some(f) = &mut this.space_view.form
                    && f.title.entity_id() == form_id
                    && let Some(a) = &mut f.advanced
                {
                    a.nodes = Some(result.and_then(|data| {
                        if data["nodes"].is_array() {
                            Ok(data)
                        } else {
                            Err("Couldn’t read host machines.")
                        }
                    }));
                    cx.notify()
                }
            },
        );
        cx.notify()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_expand_and_detect_overrides() {
        for (name, checks) in [("off", 0), ("fast", 3), ("standard", 8), ("strict", 10)] {
            let policy = policy_for(&json!({"pr_gates":{"preset":name}}));
            assert_eq!(policy["preset"], name);
            assert_eq!(
                CHECKS
                    .iter()
                    .filter(|&&(key, _)| policy[key] == true)
                    .count(),
                checks
            );
            assert_eq!(
                policy["max_changed_lines"],
                if name == "strict" { 400 } else { 600 }
            );
            assert_eq!(
                policy["max_changed_files"],
                if name == "strict" { 12 } else { 15 }
            );
        }
        let mut custom = preset("strict");
        custom["run_mode"] = json!("ask");
        assert_eq!(detect(&custom), "strict");
        custom["auto_remediate"] = json!(false);
        assert_eq!(detect(&custom), "custom");
        let edited = edited_policy(custom, " Problem, problem, Risk\nNotes ");
        assert_eq!(
            edited["required_sections"],
            json!(["Problem", "Risk", "Notes"])
        );
        assert_eq!(edited["run_mode"], "ask");
        assert_eq!(edited["preset"], "custom");
        assert_eq!(edited_policy(preset("fast"), " , "), preset("fast"));
    }

    #[test]
    fn lock_resets_host_class_defaults_and_clear_node_is_explicit() {
        for backend in ["host", "contained"] {
            let sp = json!({"name":"A","description":"","instructions":"","default_backend":backend,"host_node_id":"node","host_approval_mode":"yolo","pr_gates":{"preset":"strict"}});
            let mut options = defaults(&sp);
            options["host_locked"] = json!(true);
            assert_eq!(
                payload(Space, &sp, options, "A", "", "").unwrap(),
                json!({"host_locked":true,"default_backend":"microvm"})
            );
            let mut options = defaults(&sp);
            options["host_node_id"] = json!("");
            options["host_approval_mode"] = json!("auto");
            assert_eq!(
                payload(Space, &sp, options, "A", "", "").unwrap(),
                json!({"host_node_id":"","host_approval_mode":"auto"})
            );
            let mut options = defaults(&sp);
            options["host_node_id"] = json!("");
            options["host_approval_mode"] = json!("prompt");
            assert_eq!(
                payload(Space, &sp, options, "A", "", "").unwrap(),
                json!({"host_node_id":"","host_approval_mode":"prompt"})
            );
        }
    }

    #[test]
    fn turning_off_gates_replaces_policy_without_changing_execution() {
        let sp = json!({"name":"A","description":"","instructions":"","default_backend":"host","pr_gates":{"preset":"fast"}});
        let mut options = defaults(&sp);
        options["pr_gates"] = preset("off");
        assert_eq!(
            payload(Space, &sp, options, "A", "", "").unwrap(),
            json!({"pr_gates":preset("off")})
        );
    }

    #[test]
    fn package_input_normalizes_clears_and_rejects_invalid_names() {
        assert_eq!(
            packages("nixpkgs#rustc, git rustc").unwrap(),
            json!({"nix_packages":["git","rustc"]})
        );
        assert_eq!(packages("").unwrap(), json!({"nix_packages":[]}));
        assert!(packages("git ../invalid").is_err());
        assert!(packages("--flag").is_err());
        assert!(
            packages(
                &(0..65)
                    .map(|i| format!("pkg{i}"))
                    .collect::<Vec<_>>()
                    .join(",")
            )
            .is_err()
        );
    }

    #[test]
    fn resource_overrides_clamp_and_diff_into_space_patch() {
        let sp = json!({
            "name": "Game",
            "description": "",
            "instructions": "",
            "resource_overrides": {
                "desktop_overlay_gb": 999,
                "outbox_max_files": 0,
                "unknown": 42
            }
        });
        assert_eq!(
            resources_for(&sp),
            json!({"desktop_overlay_gb": 64, "outbox_max_files": 1})
        );

        let mut options = defaults(&sp);
        options["resource_overrides"] = json!({"desktop_overlay_gb": 24, "outbox_max_files": 32});
        assert_eq!(
            payload(Space, &sp, options, "Game", "", "").unwrap(),
            json!({"resource_overrides": {"desktop_overlay_gb": 24, "outbox_max_files": 32}})
        );
    }
}
