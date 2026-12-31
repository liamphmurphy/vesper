use super::*;
use crate::live::{Intent, Transcript};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit_assets::IconName as Glyph;
use serde_json::json;
use vesper_app_core::api::parse_chat_summary;
use vesper_transport::Method;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Prompt {
    Rename,
    Archive,
    Remove,
    Retry,
    Compact,
    Execution(&'static str),
}

impl Workspace {
    pub(super) fn refresh_context(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let doc = &mut self.pages[i];
        let Some(id) = doc.existing.clone() else {
            return;
        };
        doc.generation += 1;
        let generation = doc.generation;
        for path in [
            "",
            "/execution",
            "/canvases",
            "/followups",
            "/research",
            "/asides",
        ] {
            self.request(
                Method::GET,
                format!("/api/v1/chats/{id}{path}"),
                None,
                w,
                cx,
                move |this, result, w, cx| {
                    let d = &mut this.pages[i];
                    if d.generation != generation || d.deleted {
                        return;
                    }
                    if let Ok(v) = result {
                        match path {
                            "" => {
                                d.archived = v["archived"] == true;
                                if !d.mutating
                                    && let Some(title) = v["title"].as_str()
                                    && !title.trim().is_empty()
                                {
                                    d.page.title = title.to_owned();
                                }
                                d.extra = v;
                                this.sync_characters(i, w, cx);
                            }
                            "/execution" => d.execution = v,
                            "/canvases" => d.canvases = array(&v, "canvases"),
                            "/research" => d.jobs = array(&v, "jobs"),
                            "/followups" => d.followups = array(&v, "followups"),
                            "/asides" => {
                                d.set_asides(array(&v, "asides"));
                                this.load_aside_answers(i, w, cx);
                            }
                            _ => {}
                        }
                    }
                },
            );
        }
        if self.inspector && self.nav.current() == i {
            self.refresh_inspector(i, w, cx);
        }
    }

    pub(super) fn older(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let doc = &mut self.pages[i];
        let (Some(chat), Some(seq)) = (
            &doc.existing,
            doc.meta.first().and_then(|m| m["seq"].as_u64()),
        ) else {
            return;
        };
        if doc.loading_more {
            return;
        }
        doc.loading_more = true;
        let path = format!("/api/v1/chats/{chat}/messages?before={seq}&limit=200");
        self.request(
            Method::GET,
            path,
            None,
            w,
            cx,
            move |this, result, w, cx| {
                let doc = &mut this.pages[i];
                doc.loading_more = false;
                if doc.meta.first().and_then(|m| m["seq"].as_u64()) != Some(seq) {
                    return;
                }
                match result.and_then(|data| Transcript::parse(&data)) {
                    Ok(mut page) => {
                        let count = page.items.len();
                        if page
                            .meta
                            .last()
                            .is_some_and(|m| m["seq"].as_u64().is_none_or(|last| last >= seq))
                        {
                            doc.notice = Some("Could not load a distinct earlier page".into());
                            doc.jump = None;
                            return;
                        }
                        let old_more = doc.more;
                        doc.more = page.more && count > 0;
                        doc.scroll.prepend_with_more(count, old_more, doc.more);
                        page.items.append(&mut doc.items);
                        page.meta.append(&mut doc.meta);
                        doc.items = page.items;
                        doc.meta = page.meta;
                        doc.rebuild();
                        this.sync_characters(i, w, cx);
                        this.reveal_match(i, w, cx);
                    }
                    Err(error) => doc.notice = Some(error.into()),
                }
            },
        );
    }

    pub(super) fn change_chat(
        &mut self,
        i: usize,
        patch: Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.change_chat_then(i, patch, w, cx, |_, _, _, _| {});
    }

    /// [`Self::change_chat`], then `done` with the outcome once the server
    /// answers. Returns an error, without calling `done`, when the request
    /// could not be sent.
    pub(super) fn change_chat_then(
        &mut self,
        i: usize,
        mut patch: Value,
        w: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Result<(), &'static str>, &mut Window, &mut Context<Self>)
        + 'static,
    ) -> Result<(), &'static str> {
        let d = &mut self.pages[i];
        let Some(chat) = &d.existing else {
            return Err("Save the chat before changing it");
        };
        if d.mutating {
            return Err("Wait for the chat to finish updating");
        }
        let Some(revision) = d.extra["revision"].as_i64() else {
            let error = "Refresh the chat before changing it";
            d.notice = Some(error.into());
            cx.notify();
            return Err(error);
        };
        patch["revision"] = json!(revision);
        let path = format!("/api/v1/chats/{chat}");
        d.mutating = true;
        d.generation += 1;
        self.request(
            Method::PATCH,
            path,
            Some(patch),
            w,
            cx,
            move |this, result, w, cx| {
                let d = &mut this.pages[i];
                d.mutating = false;
                match result {
                    Ok(v) => {
                        if let Some(summary) = parse_chat_summary(v.clone()) {
                            d.adopt(summary);
                        }
                        d.archived = v["archived"] == true;
                        d.extra = v;
                        d.prompt = None;
                        d.notice = None;
                        if this.nav.current() == i && !this.account.demo {
                            if this.pages[i].space_id.is_some() {
                                this.area = sidebar::Area::Spaces;
                            } else if this.area == sidebar::Area::Spaces {
                                this.area = sidebar::Area::Chats;
                            }
                        }
                        this.refresh_context(i, w, cx);
                        done(this, Ok(()), w, cx);
                    }
                    Err(e) => {
                        d.notice = Some(e.into());
                        this.refresh_context(i, w, cx);
                        done(this, Err(e), w, cx);
                    }
                }
            },
        );
        Ok(())
    }

    pub(super) fn confirm(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let doc = &mut self.pages[i];
        let Some(chat) = doc.existing.clone() else {
            return;
        };
        if doc.mutating {
            return;
        }
        match doc.prompt.take() {
            Some(Prompt::Execution(backend)) => {
                doc.mutating = true;
                self.request(
                    Method::PUT,
                    format!("/api/v1/chats/{chat}/execution"),
                    Some(json!({"backend":backend})),
                    w,
                    cx,
                    move |this, result, w, cx| {
                        let d = &mut this.pages[i];
                        d.mutating = false;
                        match result {
                            Ok(v) => {
                                d.execution = v;
                                this.refresh_context(i, w, cx);
                            }
                            Err(e) => d.notice = Some(e.into()),
                        }
                    },
                );
            }
            Some(Prompt::Rename) => {
                let text = doc.name.read(cx).value().trim().to_owned();
                if text.is_empty() {
                    doc.notice = Some("Enter a title".into());
                } else {
                    self.change_chat(i, json!({"title":text}), w, cx);
                }
            }
            Some(Prompt::Archive) => {
                let archive = !doc.archived;
                self.change_chat(i, json!({"archived":archive}), w, cx);
            }
            Some(Prompt::Retry) => self.ask_retry(i, w, cx),
            Some(p @ (Prompt::Remove | Prompt::Compact)) => {
                doc.mutating = true;
                let delete = p == Prompt::Remove;
                let (method, path, body) = if delete {
                    (Method::DELETE, format!("/api/v1/chats/{chat}"), None)
                } else {
                    (
                        Method::POST,
                        format!("/api/v1/chats/{chat}/compact"),
                        Some(json!({})),
                    )
                };
                self.request(method, path, body, w, cx, move |this, r, _, _| {
                    let d = &mut this.pages[i];
                    d.mutating = false;
                    match r {
                        Ok(_) if delete => {
                            d.deleted = true;
                            d.session = None;
                            d.page = Page::chat("Deleted conversation");
                            d.meta.clear();
                            d.items.clear();
                            d.existing = None;
                            d.review = Default::default();
                        }
                        Ok(_) => {
                            d.notice = Some("Compaction requested".into());
                            if let Some(s) = &mut d.session {
                                s.submit(Intent::Refresh);
                            }
                        }
                        Err(e) => d.notice = Some(e.into()),
                    }
                });
            }
            None => {}
        }
        cx.notify();
    }

    pub(super) fn action_menu(&self, i: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let doc = &self.pages[i];
        let ready = doc.existing.is_some()
            && !doc.mutating
            && doc.session.as_ref().is_some_and(Session::ready);
        let archived = doc.archived;
        let spaces = self.spaces.clone();
        let weak = cx.weak_entity();
        let can_retry = doc.retry_target().is_some();
        let inspector = self.inspector_menu(i, cx);
        tool("Conversation actions", Glyph::Ellipsis).dropdown_menu_with_anchor(
            Anchor::TopRight,
            move |menu, w, cx| {
                let mut menu = inspector(menu);
                let view = weak.clone();
                menu = menu.item(
                    PopupMenuItem::new("Refresh conversation")
                        .disabled(!ready)
                        .on_click(move |_, _, cx| {
                            let _ = view.update(cx, |this, cx| {
                                if let Some(s) = &mut this.pages[i].session {
                                    s.submit(Intent::Refresh);
                                }
                                cx.notify();
                            });
                        }),
                );
                for name in [
                    "Participants and roundtable…",
                    "Second opinion…",
                    "Related…",
                    "Music…",
                    "Restore checkpoint…",
                    "Export or save to Knowledge…",
                ] {
                    let view = weak.clone();
                    menu = menu.item(PopupMenuItem::new(name).disabled(!ready).on_click(
                        move |_, w, cx| {
                            let _ = view.update(cx, |s, cx| s.chat_workflow(i, name, w, cx));
                        },
                    ));
                }
                for (name, kind, enabled) in [
                    ("Rename", Prompt::Rename, ready),
                    ("Retry last turn", Prompt::Retry, can_retry),
                    ("Compact context", Prompt::Compact, ready && !archived),
                    (
                        if archived {
                            "Restore chat"
                        } else {
                            "Archive chat"
                        },
                        Prompt::Archive,
                        ready,
                    ),
                    ("Delete chat…", Prompt::Remove, ready),
                ] {
                    let view = weak.clone();
                    menu = menu.item(PopupMenuItem::new(name).disabled(!enabled).on_click(
                        move |_, w, cx| {
                            let _ = view.update(cx, |this, cx| {
                                if kind == Prompt::Retry {
                                    this.ask_retry(i, w, cx);
                                    return;
                                }
                                let doc = &mut this.pages[i];
                                if kind == Prompt::Rename {
                                    doc.name.update(cx, |s, cx| {
                                        s.set_value(doc.page.title.clone(), w, cx)
                                    });
                                }
                                doc.prompt = Some(kind);
                                cx.notify();
                            });
                        },
                    ));
                }
                if ready {
                    let weak = weak.clone();
                    let spaces = spaces.clone();
                    menu = menu.submenu("Move to space", w, cx, move |mut menu, _, _| {
                        for (name, id) in
                            std::iter::once(("Outside spaces".to_string(), String::new()))
                                .chain(spaces.iter().map(|s| (s.name.clone(), s.id.clone())))
                        {
                            let view = weak.clone();
                            menu = menu.item(PopupMenuItem::new(name).on_click(move |_, w, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    this.change_chat(i, json!({"space_id":id}), w, cx)
                                });
                            }));
                        }
                        menu
                    });
                }
                menu
            },
        )
    }

    pub(super) fn confirmation(&self, i: usize, prompt: Prompt, cx: &mut Context<Self>) -> Div {
        let d = &self.pages[i];
        let question = match prompt {
            Prompt::Execution("host") => {
                "Use the host for future turns in this chat? Tools can access files on the host."
            }
            Prompt::Execution("contained") => "Use contained execution from the next turn?",
            Prompt::Execution("microvm") => "Use a microVM from the next turn?",
            Prompt::Execution(_) => "Follow the space’s execution settings from the next turn?",
            Prompt::Rename => "Rename chat",
            Prompt::Retry => "Replace the last reply and run this turn again?",
            Prompt::Archive if d.archived => "Restore this chat?",
            Prompt::Archive => "Archive this chat and remove its workspace?",
            Prompt::Remove => "Permanently delete this chat and its messages?",
            Prompt::Compact => "Compact this conversation’s context?",
        };
        let action = match prompt {
            Prompt::Execution("host") => "Use host",
            Prompt::Execution(_) => "Change environment",
            Prompt::Rename => "Rename",
            Prompt::Retry => "Retry",
            Prompt::Archive if d.archived => "Restore",
            Prompt::Archive => "Archive",
            Prompt::Remove => "Delete chat",
            Prompt::Compact => "Compact",
        };
        let danger = matches!(prompt, Prompt::Remove | Prompt::Execution("host"))
            || (prompt == Prompt::Archive && !d.archived);
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(question))
            .when(prompt != Prompt::Rename, |v| {
                v.child(div().text_color(rgb(MUTED)).child(d.page.title.clone()))
            })
            .when(prompt == Prompt::Rename, |v| {
                v.child(Input::new(&d.name).aria_label("New title"))
            });
        hub::decision(
            body,
            Button::new("abort")
                .track_focus(&self.cancel_focus)
                .label("Cancel")
                .on_click(cx.listener(move |s, _, _, cx| s.dismiss_confirmation(i, cx))),
            Button::new("confirm")
                .when(danger, |v| v.danger())
                .when(!danger, |v| v.primary())
                .label(action)
                .disabled(d.mutating)
                .on_click(cx.listener(move |s, _, w, cx| s.confirm(i, w, cx))),
        )
    }
}
fn array(value: &Value, key: &str) -> Vec<Value> {
    value[key].as_array().cloned().unwrap_or_default()
}

pub(super) fn unplaced_reason_label(reason: Option<&str>) -> Option<&'static str> {
    match reason? {
        "all_offline" => Some("offline"),
        "all_full" => Some("busy"),
        "all_battery_paused" => Some("paused on battery"),
        "all_draining_or_cordoned" => Some("draining"),
        "not_allowed" => Some("disconnected"),
        "missing_harness" => Some("harness unavailable"),
        "missing_capability" => Some("missing capability"),
        "platform_mismatch" => Some("platform mismatch"),
        "isolation_mismatch" => Some("no matching backend"),
        "all_revoked" => Some("revoked"),
        "no_nodes" => Some("no runners enrolled"),
        _ => None,
    }
}

/// Label and tooltip for the header runner chip.
/// Returns `None` unless the server sets `show_runner_chip: true`.
pub(super) fn runner_chip_info(execution: &Value) -> Option<(String, String)> {
    if execution["show_runner_chip"] != true {
        return None;
    }
    let is_host_class = matches!(execution["backend"].as_str(), Some("host" | "contained"));
    let pinned_host = is_host_class
        .then(|| &execution["host_node"])
        .filter(|n| n["name"].as_str().is_some_and(|s| !s.trim().is_empty()));
    let assigned = &execution["assigned_node"];
    let alt_count = execution["alternatives"]
        .as_array()
        .map(|items| items.iter().filter(|item| item["online"] == true).count())
        .unwrap_or(0);
    let name = pinned_host
        .and_then(|n| n["name"].as_str())
        .or_else(|| assigned["name"].as_str().filter(|s| !s.trim().is_empty()))
        .or_else(|| {
            execution["host_node"]["name"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
        })
        .or_else(|| {
            execution["alternatives"]
                .as_array()
                .and_then(|items| items.iter().find(|n| n["online"] == true))
                .and_then(|n| n["name"].as_str())
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or("Runner")
        .to_owned();
    let pinned_differs_from_assigned = pinned_host.is_some_and(|p| {
        let pid = p["id"].as_str().map(str::trim).filter(|s| !s.is_empty());
        let aid = assigned["id"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        pid.is_some() && aid.is_some() && pid != aid
    });
    let kind = if pinned_differs_from_assigned {
        pinned_host
            .and_then(|p| p["id"].as_str())
            .and_then(|pid| {
                execution["alternatives"]
                    .as_array()
                    .and_then(|items| items.iter().find(|n| n["id"].as_str() == Some(pid)))
            })
            .and_then(|n| n["sandbox_kind"].as_str())
    } else {
        assigned["sandbox_kind"].as_str()
    }
    .filter(|s| !s.trim().is_empty() && *s != "unknown");
    let mut tooltip = match kind {
        Some(k) => format!("Runner: {name} ({k})"),
        None => format!("Runner: {name}"),
    };
    if pinned_differs_from_assigned {
        tooltip.push_str(" · next turn");
    }
    if alt_count > 0 {
        let noun = if alt_count == 1 { "runner" } else { "runners" };
        tooltip.push_str(&format!(" · {alt_count} other {noun} online"));
    }
    Some((name, tooltip))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HostRunnerChoice {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

/// Host-runner choices for the header `runner-chip` menu.
/// Empty unless the chat is on an unlocked host-class backend (`host` or `contained`)
/// with at least one enrolled host node.
pub(super) fn runner_host_choices(execution: &Value) -> Vec<HostRunnerChoice> {
    if !matches!(execution["backend"].as_str(), Some("host" | "contained"))
        || execution["locked"] == true
    {
        return Vec::new();
    }
    let Some(nodes) = execution["host_nodes"].as_array() else {
        return Vec::new();
    };
    let valid_nodes: Vec<&Value> = nodes
        .iter()
        .filter(|n| n["id"].as_str().is_some_and(|id| !id.trim().is_empty()))
        .collect();
    if valid_nodes.is_empty() {
        return Vec::new();
    }
    let pinned_id = execution["host_node"]["id"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let assigned_id = execution["assigned_node"]["id"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut choices = Vec::with_capacity(valid_nodes.len() + 1);
    choices.push(HostRunnerChoice {
        id: String::new(),
        label: "Any online host".to_owned(),
        selected: pinned_id.is_none(),
    });
    for node in valid_nodes {
        let id = node["id"].as_str().unwrap_or_default().trim().to_owned();
        let name = node["name"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&id);
        let status = if node["online"] == true {
            "Online"
        } else {
            "Offline"
        };
        let selected = pinned_id == Some(id.as_str());
        let current = if assigned_id == Some(id.as_str()) && !selected {
            " · Current"
        } else {
            ""
        };
        let label = format!("{name} · {status}{current}");
        choices.push(HostRunnerChoice {
            id,
            label,
            selected,
        });
    }
    choices
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RunnerWaitNotice {
    Stranded {
        waiting_name: String,
        alt_id: String,
        alt_name: String,
        is_host_class: bool,
    },
    Passive {
        text: String,
    },
}

/// Computes the waiting banner shown above the composer when a turn has no
/// eligible online runner (or is stranded on an offline node with an online peer).
pub(super) fn runner_wait_notice(execution: &Value) -> Option<RunnerWaitNotice> {
    let stranded = execution["stranded"] == true;
    if stranded
        && let Some(alt) = execution["alternatives"]
            .as_array()
            .and_then(|items| items.iter().find(|n| n["online"] == true))
        && let (Some(alt_id), Some(alt_name)) = (alt["id"].as_str(), alt["name"].as_str())
    {
        let waiting_name = execution["waiting_node_name"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("runner")
            .to_owned();
        let backend = execution["current_backend"]
            .as_str()
            .or_else(|| execution["backend"].as_str())
            .unwrap_or("");
        return Some(RunnerWaitNotice::Stranded {
            waiting_name,
            alt_id: alt_id.to_owned(),
            alt_name: alt_name.to_owned(),
            is_host_class: matches!(backend, "host" | "contained"),
        });
    }
    if execution["waiting_for_runner"] == true || execution["waiting_for_host"] == true {
        let reason = unplaced_reason_label(execution["unplaced_reason"].as_str());
        let text = match reason {
            Some(r) => format!("Waiting for a runner · {r}"),
            None => "Waiting for a runner".to_owned(),
        };
        return Some(RunnerWaitNotice::Passive { text });
    }
    None
}

impl Workspace {
    pub(super) fn runner_chip(&self, i: usize, cx: &Context<Self>) -> Option<AnyElement> {
        let doc = &self.pages[i];
        let (label, tooltip) = runner_chip_info(&doc.execution)?;
        let choices = if !doc.archived && doc.existing.is_some() {
            runner_host_choices(&doc.execution)
        } else {
            Vec::new()
        };
        let button = Button::new("runner-chip")
            .small()
            .ghost()
            .rounded(px(12.))
            .label(label.clone())
            .tooltip(tooltip)
            .debug_selector(|| "runner-chip".into());
        let Some(chat_id) = doc.existing.clone().filter(|_| !choices.is_empty()) else {
            return Some(button.into_any_element());
        };
        let weak = cx.weak_entity();
        let mutating = doc.mutating;
        Some(
            button
                .dropdown_caret(true)
                .accessibility_label(format!("Host runner: {label}"))
                .disabled(mutating)
                .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                    for (idx, choice) in choices.iter().enumerate() {
                        if idx == 1 {
                            menu = menu.separator();
                        }
                        let view = weak.clone();
                        let chat = chat_id.clone();
                        let node_id = choice.id.clone();
                        let selected = choice.selected;
                        let item_label = choice.label.clone();
                        let selector = if choice.id.is_empty() {
                            "runner-choice-any".to_owned()
                        } else {
                            format!("runner-choice-{}", choice.id)
                        };
                        menu = menu.item(
                            PopupMenuItem::element(move |_, _| {
                                let selector = selector.clone();
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .debug_selector(move || selector.clone())
                                    .child(item_label.clone())
                            })
                            .accessibility_label(choice.label.clone())
                            .checked(selected)
                            .disabled(mutating)
                            .on_click(move |_, w, cx| {
                                if selected {
                                    return;
                                }
                                let _ = view.update(cx, |this, cx| {
                                    this.update_execution_host_node(i, &chat, &node_id, w, cx);
                                });
                            }),
                        );
                    }
                    menu.separator()
                        .label("Applies from the next turn")
                        .scrollable(true)
                })
                .into_any_element(),
        )
    }

    pub(super) fn runner_wait_banner(
        &self,
        i: usize,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let doc = &self.pages[i];
        let notice = runner_wait_notice(&doc.execution)?;
        let chat = doc.existing.clone();
        Some(match notice {
            RunnerWaitNotice::Stranded {
                waiting_name,
                alt_id,
                alt_name,
                is_host_class,
            } => {
                let text = format!("Waiting for {waiting_name}");
                let action_label = format!("Run on {alt_name} instead");
                let mut row = div()
                    .debug_selector(|| "runner-wait-banner".into())
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .text_color(rgb(style::ORANGE))
                    .child(text)
                    .child("·");
                if is_host_class && let Some(chat_id) = chat {
                    row = row.child(
                        Button::new("run-on-alternative")
                            .small()
                            .ghost()
                            .label(action_label)
                            .tooltip(format!("Switch this chat to {alt_name}"))
                            .debug_selector(|| "run-on-alternative".into())
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.update_execution_host_node(i, &chat_id, &alt_id, w, cx);
                            })),
                    );
                } else {
                    row = row.child(
                        Button::new("run-on-alternative")
                            .small()
                            .ghost()
                            .label(action_label)
                            .disabled(true)
                            .tooltip(format!(
                                "{alt_name} is online; explicit move controls arrive in Phase 4"
                            ))
                            .debug_selector(|| "run-on-alternative".into()),
                    );
                }
                row
            }
            RunnerWaitNotice::Passive { text } => div()
                .debug_selector(|| "runner-wait-banner".into())
                .flex()
                .items_center()
                .text_xs()
                .text_color(rgb(MUTED))
                .child(text),
        })
    }

    fn update_execution_host_node(
        &mut self,
        i: usize,
        chat: &str,
        host_node_id: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .pages
            .get(i)
            .is_none_or(|d| d.mutating || d.deleted || d.existing.as_deref() != Some(chat))
        {
            return;
        }
        self.pages[i].mutating = true;
        cx.notify();
        self.request(
            Method::PUT,
            format!("/api/v1/chats/{chat}/execution"),
            Some(json!({ "host_node_id": host_node_id })),
            w,
            cx,
            move |this, result, w, cx| {
                let d = &mut this.pages[i];
                d.mutating = false;
                match result {
                    Ok(v) => {
                        d.execution = v;
                        this.refresh_context(i, w, cx);
                    }
                    Err(e) => d.notice = Some(e.into()),
                }
            },
        );
    }

    /// Saves part of the chat's execution settings (`PUT …/execution`) and
    /// shows what the server kept; on failure, `restore` (the settings shown
    /// before an optimistic change) comes back with the error.
    pub(super) fn update_execution(
        &mut self,
        i: usize,
        chat: &str,
        body: Value,
        restore: Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pages[i].mutating = true;
        self.request(
            Method::PUT,
            format!("/api/v1/chats/{chat}/execution"),
            Some(body),
            w,
            cx,
            move |this, result, w, cx| {
                let d = &mut this.pages[i];
                d.mutating = false;
                match result {
                    Ok(v) => {
                        d.execution = v;
                        this.refresh_context(i, w, cx);
                    }
                    Err(e) => {
                        d.execution = restore;
                        d.notice = Some(e.into());
                    }
                }
            },
        );
    }

    /// Where the chat runs. What the agent may do there (Plan, Ask, Auto,
    /// Allow all) is the composer's mode pill, beside persona and model.
    pub(super) fn execution_menu(
        &self,
        i: usize,
        current: &str,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let doc = &self.pages[i];
        let weak = cx.weak_entity();
        let locked = doc.execution["locked"] == true;
        let title = match current {
            "microvm" => "microVM".to_owned(),
            "contained" => "Sandboxed".to_owned(),
            "host" => "Host".to_owned(),
            other => other.to_owned(),
        };
        Button::new("execution")
            .small()
            .rounded(px(12.))
            .label(title)
            .tooltip("Where this chat runs")
            .disabled(doc.mutating || doc.archived || doc.existing.is_none())
            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                for (label, backend) in [
                    ("Space default", "default"),
                    ("microVM", "microvm"),
                    ("Contained", "contained"),
                    ("Host", "host"),
                ] {
                    let view = weak.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label)
                            .disabled(locked && matches!(backend, "host" | "contained"))
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    this.pages[i].prompt = Some(Prompt::Execution(backend));
                                    cx.notify();
                                });
                            }),
                    );
                }
                menu.separator()
                    .label("What the agent may do is set in the composer")
            })
    }
}
