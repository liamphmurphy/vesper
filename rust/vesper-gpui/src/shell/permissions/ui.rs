use super::*;
use crate::shell::style as hig;
use Choice::*;

fn field<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().filter(|s| !s.is_empty()).unwrap_or("—")
}

fn machine(node: &Value) -> String {
    if !node.is_object() {
        return "Any online host".into();
    }
    format!(
        "{} · {} · {} · {}",
        field(node, "name"),
        field(node, "hostname"),
        field(node, "os"),
        if node["online"] == true {
            "online"
        } else {
            "offline"
        }
    )
}

impl Card {
    pub(super) fn label(&self, choice: Choice) -> &'static str {
        match choice {
            Deny if self.kind == Kind::Execution => "Decline",
            Deny if self.data["command_kind"] == "sudo" => "Skip",
            Deny => "Deny",
            Once if self.data["command_kind"] == "sudo" => "I’ve run it",
            Once => "Allow once",
            InChat => "Allow matching calls in this chat",
            AllInChat => "Allow all in this chat",
            WithPrompts => "Run with prompts",
            Unrestricted => "Run with all tools allowed",
            Always if self.kind == Kind::Secret => "Always allow reads",
            Always => "Always allow this tool",
        }
    }

    fn summary(&self, speaker: &str) -> String {
        let v = &self.data;
        let actor = match self.kind {
            Kind::Tool => "agent",
            Kind::Execution => "proposed_by",
            _ => "persona",
        };
        let who = v[actor]["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(speaker);
        let action = match self.kind {
            Kind::Tool => format!(
                "Tool · {} · {}",
                field(v, "scope"),
                field(v, "action_summary")
            ),
            Kind::Execution => format!(
                "Switch to {} · {}",
                field(v, "backend"),
                machine(&v["host_node"])
            ),
            Kind::Connector => format!(
                "{} · {} · {}",
                field(v, "connector_name"),
                field(v, "tool"),
                match v["connector_kind"].as_str() {
                    Some("desktop_stdio") => format!("On device {}", field(v, "host_name")),
                    Some("server_stdio") => "On the server".into(),
                    Some("remote_http") => "Remote HTTP".into(),
                    _ => "Connector".into(),
                }
            ),
            Kind::Secret => format!(
                "Secret {} ({}) · {} {}",
                field(v, "secret_name"),
                field(v, "secret_handle"),
                field(v, "method"),
                field(v, "url")
            ),
        };
        format!("{who} · {action}")
    }

    pub(super) fn confirmation(&self, choice: Choice, speaker: &str) -> String {
        let scope = match choice {
            InChat => format!("Allow this call and future matching calls for “{}” in this chat.", field(&self.data,"allow_in_chat_label")),
            AllInChat => "Approve ALL waiting host tools in this chat and stop asking for future calls, including installs. Sudo still asks.".into(),
            Always if self.kind == Kind::Secret => "Allow this request and future GET and HEAD requests with this secret without prompting, beyond this chat.".into(),
            Always => "Allow this connector tool now and in future chats without prompting, even with different arguments.".into(),
            WithPrompts => "Switch this chat’s execution environment and ask before tool changes. The next turn may start immediately.".into(),
            Unrestricted => "Switch this chat’s execution environment and allow tools including installs without asking. Sudo still asks. The next turn may start immediately.".into(),
            Once if self.data["command_kind"] == "sudo" => "Confirm you already ran the command yourself. Vesper will report it as completed.".into(),
            _ => "Allow this one request only.".into(),
        };
        format!("{scope}\n\n{}", self.summary(speaker))
    }

    fn context(&self) -> String {
        let v = &self.data;
        match self.kind {
            Kind::Execution => {
                let scope = match v["backend"].as_str() {
                    Some("contained") => {
                        "Sandboxed host access to the workspace and toolchains. Network through an allowlisting proxy. No other files or Keychain."
                    }
                    Some("host") => {
                        "Direct host access to files, apps, installed tools and Keychain. No Docker, services or Nix."
                    }
                    _ => "Unsupported execution environment.",
                };
                format!(
                    "{scope}\nStarts a new session with recent messages. Proposed tool mode · {}\nReason · {}",
                    field(v, "approval_mode"),
                    field(v, "reason")
                )
            }
            Kind::Connector => format!("Arguments\n{:#}", v["arguments"]),
            Kind::Secret => format!(
                "Placement · {} · key {}\nHeaders\n{:#}\nBody\n{}",
                field(v, "placement"),
                field(v, "placement_key"),
                v["headers"],
                v["body"].as_str().unwrap_or_default()
            ),
            Kind::Tool => {
                let mut lines = vec![];
                if self.host() {
                    lines.push(format!(
                        "{} · {}",
                        field(&self.execution, "current_backend"),
                        machine(&self.execution["host_node"])
                    ));
                }
                match v["command_kind"].as_str() {
                    Some("sudo") => lines.push("Requires admin access. Run it yourself in Terminal. Never enter your password here.".into()),
                    Some("install") => lines.push("Installed software stays on the machine after this chat.".into()),
                    _ => {}
                }
                for (key, label) in [
                    ("risk_summary", "Risk"),
                    ("agent_note", "Agent note"),
                    ("allow_in_chat_label", "Matching calls"),
                ] {
                    if let Some(s) = v[key].as_str().filter(|s| !s.is_empty()) {
                        lines.push(format!("{label} · {s}"));
                    }
                }
                if let Some(flags) = v["risk_flags"].as_array().filter(|a| !a.is_empty()) {
                    lines.push(format!(
                        "Risk flags · {}",
                        flags
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                if let Some(s) = v["explanation"].as_str() {
                    lines.push(format!(
                        "AI explanation ({}) · {s}",
                        field(v, "explanation_model")
                    ));
                }
                let detail = format!("{:#}", v["action_detail"]);
                if let Some(s) = v["action_preview"]
                    .as_str()
                    .filter(|s| !s.is_empty() && *s != detail)
                {
                    lines.push(format!("Preview\n{s}"));
                }
                lines.push(detail);
                lines.join("\n")
            }
        }
    }
}

impl Workspace {
    pub(in crate::shell) fn permission_warning(
        &self,
        i: usize,
        cx: &Context<Self>,
    ) -> Option<Button> {
        let p = &self.pages[i].permissions;
        let issues = [
            "Tool approvals",
            "Execution proposals",
            "Connector approvals",
            "Secret approvals",
        ]
        .into_iter()
        .zip(p.failures)
        .filter_map(|(name, failure)| failure.map(|e| format!("{name} · {e}")))
        .collect::<Vec<_>>();
        if issues.is_empty() || p.error.is_some() {
            return None;
        }
        let title = format!("{}\nClick to retry permission checks", issues.join("\n"));
        Some(
            Button::new(("permission-status", i))
                .small()
                .ghost()
                .icon(IconName::Info)
                .text_color(rgb(hig::ORANGE))
                .accessibility_label(title.clone())
                .tooltip(title)
                .disabled(p.remaining != 0 || p.deciding)
                .on_click(cx.listener(move |s, _, w, cx| s.sync_permissions(i, w, cx))),
        )
    }

    pub(in crate::shell) fn permission_cards(
        &self,
        i: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let d = &self.pages[i];
        let p = &d.permissions;
        let mut stack = div()
            .id(("permissions", i))
            .w_full()
            .max_h(px(300.))
            .overflow_y_scroll()
            .text_size(px(13.))
            .text_color(rgb(TEXT));
        if d.deleted || self.client.is_none() || d.existing.as_ref() != Some(&p.chat) {
            return stack;
        }
        if let Some(error) = &p.error {
            stack = stack.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .child(error.clone())
                    .child(
                        Button::new(("refresh-permissions", i))
                            .small()
                            .label("Refresh")
                            .disabled(p.deciding || p.remaining != 0)
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.pages[i].permissions.error = None;
                                this.sync_permissions(i, w, cx);
                                cx.notify();
                            })),
                    ),
            );
        }
        for kind in KINDS {
            for data in &p.rows[kind as usize] {
                let card = Rc::new(Card {
                    kind,
                    data: data.clone(),
                    execution: if kind == Kind::Tool {
                        d.execution.clone()
                    } else {
                        Value::Null
                    },
                });
                let key = format!("permission-{i}-{kind:?}-{}", field(data, "id"));
                let mut buttons = div().flex().flex_wrap().gap_2();
                let disclose = matches!(kind, Kind::Connector | Kind::Secret);
                let open = !disclose || p.disclosed.contains(&key);
                let disclosure_key = key.clone();
                for choice in [
                    Deny,
                    Once,
                    InChat,
                    AllInChat,
                    WithPrompts,
                    Unrestricted,
                    Always,
                ] {
                    if card.post(&p.chat, choice).is_none() {
                        continue;
                    }
                    let card = card.clone();
                    let button = Button::new(format!("{key}-{choice:?}"));
                    #[cfg(all(test, feature = "snapshots"))]
                    let button = button.debug_selector(move || format!("{kind:?}-{choice:?}"));
                    buttons = buttons.child(
                        button
                            .small()
                            .label(card.label(choice))
                            .when(choice == Once, |b| {
                                b.bg(rgb(hig::SELECTED)).text_color(rgb(hig::BLUE))
                            })
                            .when(matches!(choice, AllInChat | Always | Unrestricted), |b| {
                                b.text_color(rgb(hig::ORANGE))
                            })
                            .disabled(p.deciding || p.dirty || d.archived)
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.choose_permission(i, card.clone(), choice, w, cx)
                            })),
                    );
                }
                stack = stack.child(
                    div()
                        .mx_2()
                        .mb_2()
                        .p_3()
                        .rounded(px(13.))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .bg(rgb(SURFACE))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .mb_2()
                                .child(hig::badge(
                                    match kind {
                                        Kind::Tool => "Tool access",
                                        Kind::Connector => "Connector",
                                        Kind::Secret => "Credential use",
                                        Kind::Execution => "Environment",
                                    },
                                    hig::ORANGE,
                                    gpui_kit_assets::IconName::Shield,
                                ))
                                .when(p.dirty || p.deciding || d.archived, |v| {
                                    v.child(div().text_xs().text_color(rgb(MUTED)).child(
                                        if d.archived {
                                            "Archived · review only"
                                        } else if p.deciding {
                                            "Saving decision…"
                                        } else {
                                            "Checking for changes…"
                                        },
                                    ))
                                }),
                        )
                        .child(
                            div()
                                .id(format!("{key}-summary"))
                                .overflow_x_scroll()
                                .text_color(rgb(TEXT))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(card.summary(&d.speaker(self.account.demo))),
                        )
                        .child(
                            div()
                                .text_color(rgb(MUTED))
                                .text_size(px(12.))
                                .child(format!(
                                    "{} · {}",
                                    field(data, "created_at"),
                                    field(data, "id")
                                )),
                        )
                        .when(disclose, |v| {
                            v.child(
                                Button::new(format!("{key}-details"))
                                    .small()
                                    .ghost()
                                    .label(if open { "Hide request" } else { "Show request" })
                                    .on_click(cx.listener(move |ws, _, _, cx| {
                                        let keys = &mut ws.pages[i].permissions.disclosed;
                                        if !keys.remove(&disclosure_key) {
                                            keys.insert(disclosure_key.clone());
                                        }
                                        cx.notify();
                                    })),
                            )
                        })
                        .when(open, |v| {
                            v.child(
                                div()
                                    .id(key)
                                    .my_2()
                                    .p_2()
                                    .bg(rgb(BG))
                                    .rounded_md()
                                    .overflow_x_scroll()
                                    .font_family("Menlo")
                                    .text_size(px(12.))
                                    .child(card.context()),
                            )
                        })
                        .when(
                            [AllInChat, Always, Unrestricted]
                                .iter()
                                .any(|choice| card.post(&p.chat, *choice).is_some()),
                            |v| {
                                v.child(div().text_xs().text_color(rgb(hig::ORANGE)).mb_2().child(
                                    if card.post(&p.chat, Always).is_some() {
                                        "Always applies to future chats, too."
                                    } else {
                                        "Broader access can allow future actions without asking."
                                    },
                                ))
                            },
                        )
                        .child(buttons),
                );
            }
        }
        stack
    }
}
