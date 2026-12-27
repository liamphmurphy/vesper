use super::*;
use crate::shell::style as hig;
use Choice::*;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};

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
            WithAuto => "Run with Auto (AI review)",
            Unrestricted => "Run with all tools allowed",
            Always if self.kind == Kind::Secret => "Always allow reads",
            Always => "Always allow this tool",
        }
    }

    /// The confirmation asks about the grant and its button names the grant, never "Confirm".
    pub(super) fn question(&self, choice: Choice) -> String {
        match choice {
            Once if self.data["command_kind"] == "sudo" => "Mark this command as run?".into(),
            _ => format!("{}?", self.label(choice)),
        }
    }
    pub(super) fn grant(&self, choice: Choice) -> &'static str {
        match choice {
            Once if self.data["command_kind"] == "sudo" => "Mark as run",
            Once => "Allow once",
            InChat => "Allow matching",
            AllInChat => "Allow all",
            WithPrompts | WithAuto | Unrestricted => "Change environment",
            Always => "Always allow",
            Deny => self.label(choice),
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
            Kind::Tool => format!("{} · {}", field(v, "scope"), field(v, "action_summary")),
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
            WithAuto => "Switch this chat’s execution environment and let Auto mode approve safe routine calls while escalating risky or uncertain ones. Installs and sudo always ask. The next turn may start immediately.".into(),
            Unrestricted => "Switch this chat’s execution environment and allow tools including installs without asking. Sudo still asks. The next turn may start immediately.".into(),
            Once if self.data["command_kind"] == "sudo" => "Confirm you already ran the command yourself. Vesper will report it as completed.".into(),
            _ => "Allow this one request only.".into(),
        };
        format!("{scope}\n\n{}", self.summary(speaker))
    }

    fn command(&self) -> Option<&str> {
        if self.kind != Kind::Tool {
            return None;
        }
        let data = &self.data;
        let detail = &data["action_detail"];
        [
            &detail["tool_input"]["command"],
            &detail["tool_input"]["cmd"],
            &detail["command"],
            &detail["cmd"],
            &data["command"],
        ]
        .into_iter()
        .find_map(|v| v.as_str().filter(|v| !v.is_empty()))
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
                let verdict = v["classifier_verdict"].as_str().unwrap_or("");
                let c_reason = v["classifier_reason"].as_str().unwrap_or("");
                let c_model = v["classifier_model"].as_str().unwrap_or("");
                if !verdict.is_empty() || !c_reason.is_empty() {
                    let prefix = match verdict {
                        "escalate" => "Auto review escalated",
                        "timeout" => "Auto review timed out",
                        "error" => "Auto review failed",
                        "unavailable" => "Auto review unavailable",
                        "deterministic" => "Always asks in Auto mode",
                        _ => "Auto review",
                    };
                    let head = if c_model.is_empty() {
                        prefix.to_owned()
                    } else {
                        format!("{prefix} ({c_model})")
                    };
                    if c_reason.is_empty() {
                        lines.push(head);
                    } else {
                        lines.push(format!("{head} · {c_reason}"));
                    }
                }
                let detail = format!("{:#}", v["action_detail"]);
                if let Some(s) = v["action_preview"]
                    .as_str()
                    .filter(|s| !s.is_empty() && *s != detail)
                {
                    lines.push(format!("Preview\n{s}"));
                }
                if self.command().is_none() {
                    lines.push(detail);
                }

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
            .flex()
            .flex_col()
            .items_center()
            .w_full()
            .max_h(px(300.))
            .overflow_y_scroll()
            .px_3()
            .text_size(px(13.))
            .text_color(rgb(TEXT));
        let offline = self.client.is_none();
        #[cfg(feature = "snapshots")]
        let offline = offline && !p.example;
        if d.deleted || offline || d.existing.as_ref() != Some(&p.chat) {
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
                let mut buttons = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap_2();
                let command = card.command().map(str::to_owned);
                let disclose = matches!(kind, Kind::Connector | Kind::Secret) || command.is_some();
                let open = !disclose || p.disclosed.contains(&key);
                let disclosure_key = key.clone();
                buttons = buttons
                    .when(disclose, |v| {
                        v.child(
                            Button::new(format!("{key}-details"))
                                .small()
                                .ghost()
                                .label(if open { "Hide details" } else { "Details" })
                                .on_click(cx.listener(move |ws, _, _, cx| {
                                    let keys = &mut ws.pages[i].permissions.disclosed;
                                    if !keys.remove(&disclosure_key) {
                                        keys.insert(disclosure_key.clone());
                                    }
                                    cx.notify();
                                })),
                        )
                    })
                    .child(div().flex_1());
                let more = [InChat, AllInChat, WithAuto, Unrestricted, Always]
                    .into_iter()
                    .filter(|c| card.post(&p.chat, *c).is_some())
                    .collect::<Vec<_>>();
                if !more.is_empty() {
                    let weak = cx.weak_entity();
                    let ticket = card.clone();
                    buttons = buttons.child(
                        Button::new(format!("{key}-scope"))
                            .small()
                            .ghost()
                            .label("More options")
                            .dropdown_caret(true)
                            .disabled(p.deciding || p.dirty || d.archived)
                            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                                for &choice in &more {
                                    let weak = weak.clone();
                                    let card = ticket.clone();
                                    menu =
                                        menu.item(PopupMenuItem::new(card.label(choice)).on_click(
                                            move |_, w, cx| {
                                                let _ = weak.update(cx, |s, cx| {
                                                    s.choose_permission(
                                                        i,
                                                        card.clone(),
                                                        choice,
                                                        w,
                                                        cx,
                                                    )
                                                });
                                            },
                                        ));
                                }
                                menu
                            }),
                    );
                }
                for choice in [Deny, WithPrompts, Once] {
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
                            .label(
                                if command.is_some()
                                    && choice == Once
                                    && data["command_kind"] != "sudo"
                                {
                                    "Review command"
                                } else {
                                    card.label(choice)
                                },
                            )
                            .when(choice == Deny, |b| b.ghost())
                            .when(matches!(choice, Once | WithPrompts), |b| b.primary())
                            .disabled(p.deciding || p.dirty || d.archived)
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.choose_permission(i, card.clone(), choice, w, cx)
                            })),
                    );
                }
                let (title, art) = match kind {
                    Kind::Tool
                        if command.is_some()
                            || data["command_kind"].as_str().is_some_and(|k| !k.is_empty()) =>
                    {
                        (
                            if data["command_kind"] == "sudo" {
                                "Run this in Terminal?"
                            } else if data["command_kind"] == "install" {
                                "Install software?"
                            } else {
                                "Run this command?"
                            },
                            "terminal",
                        )
                    }
                    Kind::Tool => ("Allow this tool?", "machine"),
                    Kind::Connector => ("Allow connector access?", "connector"),
                    Kind::Secret => ("Use this credential?", "secret"),
                    Kind::Execution => ("Change environment?", "machine"),
                };
                let (status, color) = if d.archived {
                    ("Review only", MUTED)
                } else if p.deciding {
                    ("Saving…", hig::BLUE)
                } else if p.dirty {
                    ("Checking…", hig::BLUE)
                } else {
                    (
                        "Needs access",
                        if data["command_kind"] == "sudo" {
                            hig::RED
                        } else {
                            hig::ORANGE
                        },
                    )
                };
                let header = hig::review_header(div().flex().flex_wrap().items_center(), color)
                    .child(activity::illustration(art))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(100.))
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title)
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::NORMAL)
                                    .child(card.summary(&d.speaker(self.account.demo))),
                            ),
                    )
                    .child(hig::review_status(status, color));
                let created = field(data, "created_at");
                let stamp = created
                    .parse::<jiff::Timestamp>()
                    .map(|time| {
                        time.to_zoned(jiff::tz::TimeZone::system())
                            .strftime("%b %-d · %-I:%M %p")
                            .to_string()
                    })
                    .unwrap_or_else(|_| created.to_owned());
                let body = div()
                    .p(px(15.))
                    .border_t_1()
                    .border_color(rgb(hig::LINE))
                    .when_some(command.as_ref(), |v, cmd| {
                        v.child(
                            div()
                                .id(format!("{key}-command"))
                                .max_h(px(100.))
                                .overflow_scroll()
                                .rounded_md()
                                .my_2()
                                .px_3()
                                .py_2()
                                .bg(rgb(BG))
                                .text_color(rgb(TEXT))
                                .font_family("Menlo")
                                .whitespace_nowrap()
                                .child(cmd.clone()),
                        )
                        .child(
                            div()
                                .id(format!("{key}-risk"))
                                .max_h(px(90.))
                                .overflow_y_scroll()
                                .text_size(px(12.))
                                .text_color(rgb(MUTED))
                                .child(card.context()),
                        )
                    })
                    .when(open, |v| {
                        v.child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(format!("{stamp} · Request {}", field(data, "id"))),
                        )
                        .child(
                            div()
                                .id(key)
                                .my_2()
                                .p_2()
                                .bg(rgb(BG))
                                .rounded_md()
                                .max_h(px(100.))
                                .overflow_scroll()
                                .font_family("Menlo")
                                .text_size(px(12.))
                                .child(if command.is_some() {
                                    format!("{:#}", data["action_detail"])
                                } else {
                                    card.context()
                                }),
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
                    .child(buttons.pt_2().border_t_1().border_color(rgb(BORDER)));
                stack = stack.child(
                    hig::review_panel(color)
                        .flex_shrink_0()
                        .max_w(px(self.hub.appearance.column()))
                        .mb_2()
                        .child(header)
                        .child(body),
                );
            }
        }
        stack
    }
}

#[cfg(test)]
#[test]
fn confirmations_ask_about_the_grant_and_name_it_on_the_button() {
    let card = |kind: &str| Card {
        kind: Kind::Tool,
        data: serde_json::json!({ "command_kind": kind }),
        execution: Value::Null,
    };
    let host = card("");
    assert_eq!(host.question(AllInChat), "Allow all in this chat?");
    assert_eq!(host.grant(AllInChat), "Allow all");
    assert_eq!(host.question(Once), "Allow once?");
    assert_eq!(host.grant(Once), "Allow once");
    let sudo = card("sudo");
    assert_eq!(sudo.question(Once), "Mark this command as run?");
    assert_eq!(sudo.grant(Once), "Mark as run");
    for choice in [
        Once,
        InChat,
        AllInChat,
        WithPrompts,
        WithAuto,
        Unrestricted,
        Always,
    ] {
        assert_ne!(host.grant(choice), "Confirm");
    }
}

#[cfg(test)]
#[test]
fn permission_keeps_multiline_command_separate_from_risk_and_scope() {
    let command = "cargo fmt --check\ncargo test";
    let mut card = Card {
        kind: Kind::Tool,
        data: serde_json::json!({
            "action_detail":{"tool_input":{"command":command}},
            "risk_summary":"Runs local code", "scope":"Workspace"
        }),
        execution: Value::Null,
    };
    assert_eq!(card.command(), Some(command));
    assert!(card.context().contains("Runs local code"));
    assert!(card.summary("Judy").contains("Workspace"));
    assert!(!card.context().contains("tool_input"));
    card.data["classifier_verdict"] = serde_json::json!("escalate");
    card.data["classifier_reason"] = serde_json::json!("Sends data to external URL");
    card.data["classifier_model"] = serde_json::json!("claude-haiku");
    let ctx = card.context();
    assert!(ctx.contains("Auto review escalated (claude-haiku) · Sends data to external URL"));
    card.kind = Kind::Secret;
    assert_eq!(card.command(), None);
}
