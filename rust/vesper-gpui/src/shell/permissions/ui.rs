use super::*;
use crate::shell::style as hig;
use Choice::*;
use gpui_kit_assets::IconName as Glyph;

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

    /// The card's own button, shorter than `label` because the action bar shows
    /// every grant side by side. The matching scope follows as its own text.
    fn button_label(&self, choice: Choice) -> &'static str {
        match choice {
            InChat => "Allow matching",
            AllInChat => "Allow all in chat",
            _ => self.label(choice),
        }
    }

    /// Grants that outlast this one request. They are drawn apart from the
    /// one-time grant, and this text is their tooltip.
    fn lasting(&self, choice: Choice) -> Option<&'static str> {
        match choice {
            InChat => Some("Also allows future matching calls in this chat."),
            AllInChat => Some(
                "Stops asking for host tools in this chat, including installs. Sudo still asks.",
            ),
            Always => Some("Applies to future chats, too."),
            Unrestricted => {
                Some("Allows tools including installs without asking. Sudo still asks.")
            }
            _ => None,
        }
    }

    /// Where a host tool runs, for the header chip: backend, machine and whether it is online.
    fn place(&self) -> Option<(String, bool)> {
        if self.kind != Kind::Tool || !self.host() {
            return None;
        }
        let backend = match self.execution["current_backend"].as_str() {
            Some("contained") => "Contained",
            _ => "Host",
        };
        let node = &self.execution["host_node"];
        Some(match node["name"].as_str().filter(|s| !s.is_empty()) {
            Some(name) => (format!("{backend} · {name}"), node["online"] == true),
            None => (backend.to_owned(), true),
        })
    }

    /// The one line a command card shows under the command: the risk, then how
    /// Auto review handled it. Everything else waits behind Details.
    fn headline(&self) -> (String, Option<String>) {
        (
            field(&self.data, "risk_summary").to_owned(),
            self.auto_review(),
        )
    }

    /// How Auto review handled the call and which model reviewed it; absent
    /// when Auto review never saw it.
    fn auto_review(&self) -> Option<String> {
        let v = &self.data;
        let verdict = v["classifier_verdict"].as_str().unwrap_or("");
        let head = match verdict {
            "" if v["classifier_reason"].as_str().is_none_or(str::is_empty) => return None,
            "escalate" => "Auto review escalated",
            "timeout" => "Auto review timed out",
            "error" => "Auto review failed",
            "unavailable" => "Auto review unavailable",
            "deterministic" => "Always asks in Auto mode",
            _ => "Auto review",
        };
        Some(match v["classifier_model"].as_str() {
            Some(model) if !model.is_empty() => format!("{head} ({model})"),
            _ => head.to_owned(),
        })
    }

    /// Safety copy that must stay visible on a host command, never behind Details.
    fn standing_note(&self) -> Option<&'static str> {
        match self.data["command_kind"].as_str() {
            Some("sudo") => Some(
                "Requires admin access. Run it yourself in Terminal. Never enter your password here.",
            ),
            Some("install") => Some("Installed software stays on the machine after this chat."),
            _ => None,
        }
    }

    /// How a waiting request reads in the queue row under the open card.
    fn queue_label(&self) -> String {
        let text = self
            .command()
            .or_else(|| {
                self.data["allow_in_chat_label"]
                    .as_str()
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                self.data["action_summary"]
                    .as_str()
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(match self.kind {
                Kind::Tool => "Tool call",
                Kind::Connector => "Connector access",
                Kind::Secret => "Credential use",
                Kind::Execution => "Environment change",
            });
        let line = text.lines().next().unwrap_or_default();
        match line.char_indices().nth(32) {
            Some((end, _)) => format!("{}…", &line[..end]),
            None if line.len() < text.len() => format!("{line}…"),
            None => line.to_owned(),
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
                if let Some(note) = self.standing_note() {
                    lines.push(note.into());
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
                if let Some(head) = self.auto_review() {
                    match v["classifier_reason"].as_str().filter(|s| !s.is_empty()) {
                        Some(reason) => lines.push(format!("{head} · {reason}")),
                        None => lines.push(head),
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
        // No height cap or scroll here: the open card bounds its own body and
        // keeps its actions outside any scroll area, so they are always in view.
        let stack = div()
            .id(("permissions", i))
            .flex()
            .flex_col()
            .items_center()
            .w_full()
            .px_3()
            .text_size(px(13.))
            .text_color(rgb(TEXT));
        #[cfg(all(test, feature = "snapshots"))]
        let stack = stack.debug_selector(|| "Permission-Stack".into());
        let mut stack = stack;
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
        let cards = KINDS
            .into_iter()
            .flat_map(|kind| p.rows[kind as usize].iter().map(move |data| (kind, data)))
            .map(|(kind, data)| {
                let card = Rc::new(Card {
                    kind,
                    data: data.clone(),
                    execution: if kind == Kind::Tool {
                        d.execution.clone()
                    } else {
                        Value::Null
                    },
                });
                (
                    format!("permission-{i}-{kind:?}-{}", field(data, "id")),
                    card,
                )
            })
            .collect::<Vec<_>>();
        // One request is open at a time; the rest wait in a single row under it.
        let Some(open) = cards
            .iter()
            .position(|(key, _)| p.focus.as_ref() == Some(key))
            .or((!cards.is_empty()).then_some(0))
        else {
            return stack;
        };
        let column = px(self.hub.appearance.column());
        let (key, card) = cards[open].clone();
        stack = stack.child(self.permission_card(i, key, card, cx));
        if cards.len() > 1 {
            let next = cards[(open + 1) % cards.len()].0.clone();
            let waiting = cards
                .iter()
                .enumerate()
                .filter(|(n, _)| *n != open)
                .map(|(_, (_, card))| card.queue_label())
                .collect::<Vec<_>>()
                .join(" · ");
            let next_button = Button::new(("permission-next", i));
            #[cfg(all(test, feature = "snapshots"))]
            let next_button = next_button.debug_selector(|| "Permission-Next".into());
            stack = stack.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .max_w(column)
                    .mb_2()
                    .pl_3()
                    .pr_1()
                    .py_1()
                    .rounded(px(10.))
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .child(hig::review_status(
                        format!("+{}", cards.len() - 1),
                        hig::ORANGE,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(rgb(MUTED))
                            .child(format!("more waiting · {waiting}")),
                    )
                    .child(
                        next_button
                            .small()
                            .ghost()
                            .label("Review next")
                            .icon(IconName::ChevronRight)
                            .on_click(cx.listener(move |ws, _, _, cx| {
                                ws.pages[i].permissions.focus = Some(next.clone());
                                cx.notify();
                            })),
                    ),
            );
        }
        stack
    }

    fn permission_card(
        &self,
        i: usize,
        key: String,
        card: Rc<Card>,
        cx: &mut Context<Self>,
    ) -> Div {
        let d = &self.pages[i];
        let p = &d.permissions;
        let kind = card.kind;
        let data = &card.data;
        let blocked = p.deciding || p.dirty || d.archived;
        let command = card.command().map(str::to_owned);
        let disclose = matches!(kind, Kind::Connector | Kind::Secret) || command.is_some();
        let open = !disclose || p.disclosed.contains(&key);
        let disclosure_key = key.clone();
        let details = disclose.then(|| {
            let button = Button::new(format!("{key}-details"));
            #[cfg(all(test, feature = "snapshots"))]
            let button = button.debug_selector(|| "Permission-Details".into());
            button
                .small()
                .ghost()
                .label(if open { "Hide details" } else { "Details" })
                .icon(if open {
                    IconName::ChevronUp
                } else {
                    IconName::ChevronDown
                })
                .on_click(cx.listener(move |ws, _, _, cx| {
                    let keys = &mut ws.pages[i].permissions.disclosed;
                    if !keys.remove(&disclosure_key) {
                        keys.insert(disclosure_key.clone());
                    }
                    cx.notify();
                }))
        });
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
                    // Wide enough that the place and status chips wrap below the
                    // title instead of squeezing it into a column.
                    .min_w(px(220.))
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title)
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(rgb(MUTED))
                            .child(card.summary(&d.speaker(self.account.demo))),
                    ),
            )
            .child(
                // The place and status chips wrap together, never one without the other.
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .when_some(card.place(), |chips, (place, online)| {
                        chips.child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap(px(6.))
                                .px(px(9.))
                                .py(px(3.))
                                .rounded_full()
                                .bg(rgb(hig::RAISED))
                                .border_1()
                                .border_color(rgb(BORDER))
                                .text_size(px(12.))
                                .text_color(rgb(MUTED))
                                .child(div().size(px(7.)).rounded_full().bg(rgb(if online {
                                    hig::GREEN
                                } else {
                                    hig::SOFT
                                })))
                                .child(place),
                        )
                    })
                    .child(hig::review_status(status, color)),
            );

        let created = field(data, "created_at");
        let stamp = created
            .parse::<jiff::Timestamp>()
            .map(|time| {
                time.to_zoned(jiff::tz::TimeZone::system())
                    .strftime("%b %-d · %-I:%M %p")
                    .to_string()
            })
            .unwrap_or_else(|_| created.to_owned());
        // The body scrolls on its own so a long command or open details never
        // push the actions out of view.
        let mut body = div()
            .id(format!("{key}-body"))
            .flex()
            .flex_col()
            .gap_2()
            .max_h(px(190.))
            .overflow_y_scroll()
            .px(px(15.))
            .py(px(12.))
            .border_t_1()
            .border_color(rgb(hig::LINE));
        let mut details = details;
        if let Some(cmd) = &command {
            let (risk, review) = card.headline();
            body = body
                .child(
                    div()
                        .id(format!("{key}-command"))
                        .flex_none()
                        .max_h(px(66.))
                        .overflow_y_scroll()
                        .rounded_md()
                        .px_3()
                        .py_2()
                        .bg(rgb(hig::SUNKEN))
                        .border_1()
                        .border_color(rgb(hig::LINE))
                        .font_family("Menlo")
                        .text_size(px(12.5))
                        .child(cmd.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(hig::icon(Glyph::CircleAlert, color, 14.))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .flex_1()
                                .min_w_0()
                                .gap_x_1()
                                .text_size(px(12.5))
                                .child(risk)
                                .when_some(review, |line, review| {
                                    line.child(
                                        div().text_color(rgb(MUTED)).child(format!("· {review}")),
                                    )
                                }),
                        )
                        .children(details.take()),
                )
                .when_some(card.standing_note(), |body, note| {
                    body.child(div().text_size(px(12.)).text_color(rgb(color)).child(note))
                });
        }
        if open {
            body = body
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child(format!("{stamp} · Request {}", field(data, "id"))),
                )
                .when(command.is_some(), |body| {
                    body.child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(MUTED))
                            .child(card.context()),
                    )
                })
                .child(
                    div()
                        .id(key.clone())
                        .flex_none()
                        .p_2()
                        .bg(rgb(BG))
                        .rounded_md()
                        .overflow_x_scroll()
                        .font_family("Menlo")
                        .text_size(px(12.))
                        .child(if command.is_some() {
                            format!("{:#}", data["action_detail"])
                        } else {
                            card.context()
                        }),
                );
        }

        // Deny (and Details, for cards without a command) lead; the grants wrap
        // as a group against the trailing edge so the primary stays last.
        let mut lead = div().flex().flex_none().items_center().gap_2();
        let mut grants = div()
            .flex()
            .flex_1()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap_2();
        // Every grant is its own button, so a broader one is never hidden behind
        // a menu. The one-time grant is last and primary.
        for choice in [
            Deny,
            InChat,
            AllInChat,
            WithAuto,
            Unrestricted,
            Always,
            WithPrompts,
            Once,
        ] {
            if card.post(&p.chat, choice).is_some() {
                let button = Button::new(format!("{key}-{choice:?}"));
                #[cfg(all(test, feature = "snapshots"))]
                let button = button.debug_selector(move || format!("{kind:?}-{choice:?}"));
                let broad = matches!(choice, AllInChat | Always | Unrestricted);
                let scope = data["allow_in_chat_label"]
                    .as_str()
                    .filter(|s| choice == InChat && !s.is_empty())
                    .map(str::to_owned);
                let card = card.clone();
                let button = button
                    .small()
                    .label(card.button_label(choice))
                    .when(choice == Deny, |b| b.ghost())
                    .when(matches!(choice, Once | WithPrompts), |b| b.primary())
                    .when(!matches!(choice, Deny | Once | WithPrompts), |b| {
                        b.outline()
                    })
                    .when(broad, |b| {
                        b.text_color(rgb(hig::ORANGE))
                            .border_color(rgb(hig::ORANGE).opacity(0.45))
                    })
                    .when_some(card.lasting(choice), |b, tip| b.tooltip(tip))
                    .when_some(scope, |b, scope| {
                        b.child(
                            div()
                                .font_family("Menlo")
                                .text_size(px(12.))
                                .text_color(rgb(MUTED))
                                .child(scope),
                        )
                    })
                    .disabled(blocked)
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.choose_permission(i, card.clone(), choice, w, cx)
                    }));
                if choice == Deny {
                    lead = lead.child(button);
                } else {
                    grants = grants.child(button);
                }
            }
        }
        let actions = div()
            .flex()
            .items_center()
            .gap_2()
            .px(px(15.))
            .py(px(10.))
            .border_t_1()
            .border_color(rgb(hig::LINE))
            .bg(rgb(hig::CHROME))
            .child(lead.children(details.take()))
            .child(grants);
        let has_body = command.is_some() || open;
        let panel = hig::review_panel(color);
        #[cfg(all(test, feature = "snapshots"))]
        let panel = panel.debug_selector(|| "Permission-Card".into());
        panel
            .flex_shrink_0()
            .max_w(px(self.hub.appearance.column()))
            .mb_2()
            .child(header)
            .when(has_body, |panel| panel.child(body))
            .child(actions)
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
