//! Reply commands are bound to the message the person opened, even if history
//! is prepended or a different conversation becomes active while a menu is up.
use super::*;
use crate::live::Intent;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit_assets::IconName as Glyph;
use serde_json::json;
use std::{collections::HashMap, rc::Rc, time::Duration};
use vesper_transport::Method;

// Keep the focus style on the actual tab stop. A transparent parent would
// also hide the focused control, even when its own focus ring is painted.
pub(super) fn reveal_action(button: Button) -> Button {
    button
        .opacity(0.)
        .group_hover("chat-message", |v| v.opacity(1.))
        .focus(|v| v.opacity(1.))
}

#[derive(Clone, Copy)]
enum Command {
    Save,
    Thread,
    Opinion,
    Fork,
    Eval,
    Speak,
    Link,
    Details,
    Other,
}

#[derive(Default)]
pub(super) struct Feedback {
    flash: Option<(String, &'static str, Rc<()>)>,
    bookmarks: HashMap<String, Save>,
}
#[derive(Clone, Copy)]
enum Save {
    Pending(bool),
    Failed(bool),
}

#[derive(PartialEq)]
pub(super) struct RetryTarget {
    chat: String,
    text: String,
    tail: Vec<(String, String)>,
}
impl Document {
    fn editable_reply(&self) -> bool {
        self.existing.is_some()
            && !self.deleted
            && !self.archived
            && !self.mutating
            && !self.editing
            && self.outgoing.is_none()
            && self.dock_send.is_none()
            && self
                .session
                .as_ref()
                .is_some_and(|s| s.ready() && s.proposal.is_none())
    }
    pub(super) fn retry_target(&self) -> Option<RetryTarget> {
        if !self.editable_reply() {
            return None;
        }
        let start = self.items.iter().rposition(|m| m.role == "user")?;
        let m = &self.items[start];
        Some(RetryTarget {
            chat: self.existing.clone()?,
            text: m.body_md.clone(),
            tail: self.items[start..]
                .iter()
                .map(|m| (m.id.clone(), m.body_md.clone()))
                .collect(),
        })
    }
}
impl Workspace {
    pub(super) fn ask_retry(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let doc = &self.pages[i];
        let Some(target) = doc.retry_target() else {
            return;
        };
        let name = doc
            .page
            .messages
            .last()
            .filter(|_| doc.items.last().is_some_and(|m| m.role == "assistant"))
            .map(|m| m.author.clone())
            .unwrap_or_else(|| doc.speaker(false));
        let mut excerpt = target.text.chars().take(240).collect::<String>();
        if excerpt.len() < target.text.len() {
            excerpt.push('…')
        }
        let count = target.tail.len() - 1;

        let speakers = doc
            .page
            .messages
            .iter()
            .rev()
            .take(count)
            .rev()
            .map(|m| m.author.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let title = match count {
            0 => "Retry your last message?".to_owned(),
            1 => format!("Replace {name}’s last reply?"),
            _ => format!("Replace all {count} replies?"),
        };
        let detail = match count {
            0 => format!("{name} will answer your last message again."),
            1 => format!(
                "{name} will answer your last message again. The new reply will replace the current one."
            ),
            _ => format!(
                "Retry removes all {count} messages after yours from {speakers}. Files and tool actions won’t be undone."
            ),
        };
        let sheet = hub::Sheet::new(
            title,
            format!("{detail}\n\nYour message\n{excerpt}\n\nYour draft stays in the composer."),
        )
        .on_cancel("Cancel", |_, _, _| {})
        .action(
            match count {
                0 => "Retry message",
                1 => "Replace reply",
                _ => "Replace replies",
            },
            move |ws, _, w, cx| {
                if ws.nav.current() != i || ws.pages[i].retry_target().as_ref() != Some(&target) {
                    return Err(
                        "This conversation changed. Close this dialog and review the latest reply."
                            .into(),
                    );
                }
                let doc = &mut ws.pages[i];
                let mut options = doc.options.clone();
                options.expected_tail = Some(target.tail.clone());
                options.files.clear();
                options.context_refs.clear();
                options.research = false;
                options.voice = false;
                let session = doc.session.as_mut().ok_or("This chat is offline.")?;
                session.submit(Intent::Send {
                    delivery: None,
                    text: target.text.clone(),
                    options: Box::new(options),
                    edit: true,
                });
                if !session.busy {
                    return Err("Couldn’t retry. Reconnect and try again.".into());
                }
                ws.close_sheet(cx);
                ws.pages[i].editor.update(cx, |s, cx| s.focus(w, cx));
                Ok(())
            },
        );
        self.show_sheet(sheet, w, cx);
    }
    fn reply_feedback(
        &mut self,
        i: usize,
        id: String,
        label: &'static str,
        cx: &mut Context<Self>,
    ) {
        let token = Rc::new(());
        self.pages[i].feedback.flash = Some((id, label, token.clone()));
        cx.notify();
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1800))
                .await;
            let _ = weak.update(cx, |ws, cx| {
                if let Some(d) = ws.pages.get_mut(i)
                    && d.feedback
                        .flash
                        .as_ref()
                        .is_some_and(|(_, _, t)| Rc::ptr_eq(t, &token))
                {
                    d.feedback.flash = None;
                    cx.notify()
                }
            });
        })
        .detach();
    }
    pub(super) fn toggle_bookmark(
        &mut self,
        i: usize,
        n: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let d = &mut self.pages[i];
        let (Some(chat), Some(item), Some(meta)) =
            (d.existing.clone(), d.items.get(n), d.meta.get(n))
        else {
            return;
        };
        let id = item.id.clone();
        if meta["id"] != id || d.deleted {
            return;
        }
        let desired = match d.feedback.bookmarks.get(&id) {
            Some(Save::Pending(_)) => return,
            Some(Save::Failed(desired)) => *desired,
            None => meta["bookmarked"] != true,
        };
        d.feedback
            .bookmarks
            .insert(id.clone(), Save::Pending(desired));
        d.feedback.flash = None;
        cx.notify();
        self.request(
            Method::PATCH,
            format!("/api/v1/chats/{chat}/messages/{id}/bookmark"),
            Some(json!({"bookmarked":desired})),
            w,
            cx,
            move |ws, result, _, cx| {
                let Some(d) = ws
                    .pages
                    .get_mut(i)
                    .filter(|d| d.existing.as_ref() == Some(&chat))
                else {
                    return;
                };
                d.feedback.bookmarks.remove(&id);
                let Some(meta) = d.meta.iter_mut().find(|m| m["id"] == id) else {
                    return;
                };
                if result.is_ok_and(|v| v["message_id"] == id && v["bookmarked"] == desired) {
                    meta["bookmarked"] = json!(desired);
                    ws.reply_feedback(
                        i,
                        id,
                        if desired {
                            "Bookmarked"
                        } else {
                            "Bookmark removed"
                        },
                        cx,
                    );
                } else {
                    d.feedback.bookmarks.insert(id, Save::Failed(desired));
                    cx.notify()
                }
            },
        );
    }

    pub(super) fn reply_bar(
        &self,
        i: usize,
        n: usize,
        m: &model::Message,
        cx: &mut Context<Self>,
    ) -> Div {
        let d = &self.pages[i];
        let user = m.author == "You";
        let personal = self.personal_chat_view(i);
        let meta = d.meta.get(n).unwrap_or(&Value::Null);
        let id = meta["id"].as_str().unwrap_or_default().to_owned();
        let assistant = meta["role"] == "assistant";
        let flash = d
            .feedback
            .flash
            .as_ref()
            .filter(|(key, _, _)| *key == id)
            .map(|(_, label, _)| *label);
        let quiet = personal && flash.is_none() && !d.feedback.bookmarks.contains_key(&id);
        let button = |label: &'static str| {
            Button::new((label, n))
                .when(quiet, reveal_action)
                .small()
                .ghost()
                .tooltip(label)
                .accessibility_label(label)
        };
        let text = m.body.clone();
        let key = id.clone();
        let mut bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .w_full()
            .max_w(px(self.hub.appearance.column()))
            .text_xs()
            .text_color(rgb(MUTED))
            .when(user, |v| v.justify_end())
            .when(!user && !personal, |v| {
                v.pl(px(self.hub.appearance.diameter() + 10.))
            })
            .child(
                button(if user { "Copy message" } else { "Copy reply" })
                    .debug_selector(move || format!("reply-copy-{n}"))
                    .icon(Glyph::Copy)
                    .when(flash == Some("Copied"), |b| {
                        b.icon(Glyph::Check).text_color(rgb(style::GREEN))
                    })
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                        ws.reply_feedback(i, key.clone(), "Copied", cx)
                    })),
            );
        if let Some(chat) = d.existing.clone()
            && d.items.get(n).is_some_and(|m| m.id == id)
            && !d.deleted
        {
            let editable = d.editable_reply();
            let saving = d.feedback.bookmarks.get(&id);
            let marked = match saving {
                Some(Save::Pending(b)) => *b,
                _ => meta["bookmarked"] == true,
            };
            bar = bar.child(
                button(if marked {
                    "Remove bookmark"
                } else {
                    "Bookmark message"
                })
                .icon(Glyph::Bookmark)
                .debug_selector(move || format!("reply-bookmark-{n}"))
                .when(marked, |b| {
                    b.bg(rgb(style::SELECTED)).text_color(rgb(style::BLUE))
                })
                .disabled(matches!(saving, Some(Save::Pending(_))))
                .on_click(cx.listener(move |ws, _, w, cx| ws.toggle_bookmark(i, n, w, cx))),
            );
            if editable
                && assistant
                && n + 1 == d.items.len()
                && d.items.iter().any(|m| m.role == "user")
            {
                bar = bar.child(
                    button("Retry turn")
                        .icon(Glyph::RotateCcw)
                        .debug_selector(|| "reply-retry".into())
                        .on_click(cx.listener(move |ws, _, w, cx| ws.ask_retry(i, w, cx))),
                );
            }
            if editable && user && !d.items[n + 1..].iter().any(|m| m.role == "user") {
                bar = bar.child(
                    button("Edit last message")
                        .label("Edit")
                        .on_click(cx.listener(move |ws, _, w, cx| ws.edit_last(i, w, cx))),
                );
            }
            let weak = cx.weak_entity();
            let read = self.can_read(i, n);
            let link = self.chat_link_for_reply(n).is_some();
            let key = id.clone();
            bar = bar.child(
                button("More actions")
                    .icon(Glyph::Ellipsis)
                    .debug_selector(move || format!("reply-more-{n}"))
                    .dropdown_menu_with_anchor(Anchor::TopLeft, move |mut menu, _, _| {
                        for (command, name, icon, show, enabled) in [
                            (
                                Command::Save,
                                "Save to Knowledge…",
                                Glyph::BookOpen,
                                true,
                                true,
                            ),
                            (
                                Command::Thread,
                                "Start a thread…",
                                Glyph::MessagesSquare,
                                true,
                                true,
                            ),
                            (
                                Command::Opinion,
                                "Second opinion…",
                                Glyph::MessagesSquare,
                                true,
                                editable,
                            ),
                            (
                                Command::Fork,
                                "Fork conversation…",
                                Glyph::GitBranch,
                                true,
                                editable,
                            ),
                            (
                                Command::Eval,
                                "Promote to Eval…",
                                Glyph::Target,
                                assistant,
                                true,
                            ),
                            (Command::Speak, "Read aloud", Glyph::Volume2, read, true),
                            (Command::Link, "Copy chat link", Glyph::Link, link, true),
                            (
                                Command::Details,
                                "Turn details",
                                Glyph::Info,
                                assistant,
                                true,
                            ),
                            (
                                Command::Other,
                                "Message actions…",
                                Glyph::Ellipsis,
                                true,
                                true,
                            ),
                        ] {
                            if !show {
                                continue;
                            }
                            if matches!(command, Command::Speak | Command::Details) {
                                menu = menu.separator()
                            }
                            let (view, id, chat) = (weak.clone(), key.clone(), chat.clone());
                            menu = menu.item(
                                PopupMenuItem::new(name)
                                    .icon(icon)
                                    .disabled(!enabled)
                                    .on_click(move |_, w, cx| {
                                        let _ = view.update(cx, |ws, cx| {
                                            if ws.nav.current() != i
                                                || ws.pages[i].existing.as_ref() != Some(&chat)
                                            {
                                                return;
                                            }
                                            let Some(n) =
                                                ws.pages[i].items.iter().position(|m| m.id == id)
                                            else {
                                                return;
                                            };
                                            match command {
                                                Command::Save => ws.share_chat(i, Some(n), w, cx),
                                                Command::Thread => {
                                                    ws.start_reply_thread(id.clone(), w, cx)
                                                }
                                                Command::Opinion
                                                    if ws.pages[i].editable_reply() =>
                                                {
                                                    ws.second_opinion(i, Some(n), w, cx)
                                                }
                                                Command::Fork if ws.pages[i].editable_reply() => {
                                                    ws.fork_at(i, n, w, cx)
                                                }
                                                Command::Eval => ws.capture_eval(i, n, w, cx),
                                                Command::Speak => ws.start_reading(i, n, w, cx),
                                                Command::Link => {
                                                    if let Some(url) = ws.chat_link_for_reply(n) {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(url),
                                                        );
                                                        ws.reply_feedback(
                                                            i,
                                                            id.clone(),
                                                            "Link copied",
                                                            cx,
                                                        )
                                                    }
                                                }
                                                Command::Details => {
                                                    let open = &mut ws.pages[i].open_turn_details;
                                                    if !open.remove(&id) {
                                                        open.insert(id.clone());
                                                    }
                                                    ws.pages[i].scroll.invalidate();
                                                    cx.notify()
                                                }
                                                Command::Other => ws.message_actions(i, n, w, cx),
                                                Command::Opinion | Command::Fork => {}
                                            }
                                        });
                                    }),
                            );
                        }
                        menu
                    }),
            );
            if let Some(Save::Failed(wanted)) = saving {
                bar = bar
                    .child(div().text_color(rgb(style::ORANGE)).child(if *wanted {
                        "Couldn’t save"
                    } else {
                        "Couldn’t remove bookmark"
                    }))
                    .child(
                        button("Try again")
                            .label("Try again")
                            .debug_selector(move || format!("bookmark-retry-{n}"))
                            .text_color(rgb(style::BLUE))
                            .on_click(
                                cx.listener(move |ws, _, w, cx| ws.toggle_bookmark(i, n, w, cx)),
                            ),
                    );
            }
        }
        bar.child(self.media_actions(i, n, cx))
            .when_some(flash, |v, label| {
                v.child(div().text_color(rgb(style::GREEN)).child(label))
            })
            .when(
                !personal && user && flash.is_none() && !d.feedback.bookmarks.contains_key(&id),
                |v| {
                    v.opacity(0.)
                        .group_hover("chat-message", |v| v.opacity(1.))
                        .in_focus(|v| v.opacity(1.))
                },
            )
    }
}
