//! Asides in the chat transcript. An aside is a side question asked while a
//! turn runs; its own hidden chat answers it without interrupting the turn.
//! The running turn's asides sit as cards under its live row, in the order
//! they were asked. Once the reply lands they fold into one chip under it.
//! Threads (anchored to a message) and second opinions stay in the Threads
//! panel: the shared grouping in `vesper-client-store` leaves them out.
use super::*;
use crate::shell::style as hig;
use gpui_kit_assets::IconName as Glyph;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use vesper_client_store::chat_stream::aside::{
    CsAsideContent, CsAsideInput, CsAsideMessageInput, CsAsideStatus, CsReplyTurnWindow,
    cs_asides_by_reply_indices, cs_asides_content, cs_asides_count_label,
    cs_asides_in_window_indices,
};
use vesper_client_store::turn_activity::{TaChatMessageInput, ta_running_since, ta_turn_windows};
use vesper_transport::Method;

/// The server answers at most this many asides of one chat at a time.
const RUNNING_CAP: usize = 3;
/// Messages read for a live card: the question and its answer, with room for a retry.
const ANSWER_PAGE: usize = 10;

/// What the transcript derives from a chat's asides.
#[derive(Default)]
pub(super) struct Cache {
    /// The messages of asides shown as live cards, with the state they were read at.
    answers: HashMap<String, (String, Vec<CsAsideMessageInput>)>,
    loading: HashSet<(String, String)>,
    layout: RefCell<Option<(u64, Layout)>>,
}

#[derive(Default)]
struct Layout {
    by_reply: HashMap<String, Vec<usize>>,
    live: Vec<usize>,
}

fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_owned()
}

/// Changes when an aside's answer may have: reread its messages then.
fn answer_key(aside: &Value) -> String {
    format!(
        "{}|{}|{}",
        text(aside, "state"),
        text(aside, "last_message_at"),
        text(aside, "updated_at")
    )
}

fn time(aside: &Value) -> Option<String> {
    ["last_message_at", "updated_at"]
        .iter()
        .find_map(|k| aside[*k].as_str()?.parse::<jiff::Timestamp>().ok())
        .map(|t| {
            t.to_zoned(jiff::tz::TimeZone::system())
                .strftime("%-I:%M")
                .to_string()
        })
}

fn epoch(aside: &Value) -> i64 {
    aside["created_at"]
        .as_str()
        .and_then(|t| t.parse::<jiff::Timestamp>().ok())
        .map_or(i64::MAX, |t| t.as_millisecond())
}

/// The turn windows depend only on the messages' ids and times, so the
/// first and last message stand in for the whole transcript.
fn fingerprint(meta: &[Value], asides: &[Value], live: bool) -> u64 {
    let mut h = DefaultHasher::new();
    live.hash(&mut h);
    meta.len().hash(&mut h);
    for m in [meta.first(), meta.last()].into_iter().flatten() {
        m["id"].as_str().hash(&mut h);
        m["created_at"].as_str().hash(&mut h);
        m["role"].as_str().hash(&mut h);
    }
    for a in asides {
        a["id"].as_str().hash(&mut h);
        a["created_at"].as_str().hash(&mut h);
        a["anchor_message_id"].as_str().hash(&mut h);
        a["second_opinion"].as_bool().hash(&mut h);
    }
    h.finish()
}

fn layout(meta: &[Value], asides: &[Value], live: bool) -> Layout {
    let inputs: Vec<CsAsideInput> = asides
        .iter()
        .map(|a| CsAsideInput {
            created_at: text(a, "created_at"),
            anchor_message_id: a["anchor_message_id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            second_opinion: a["second_opinion"].as_bool(),
        })
        .collect();
    let messages: Vec<TaChatMessageInput> = meta
        .iter()
        .filter_map(|m| {
            Some(TaChatMessageInput {
                id: m["id"].as_str().filter(|s| !s.is_empty())?.to_owned(),
                role: text(m, "role"),
                created_at: m["created_at"].as_str()?.to_owned(),
                run_id: m["run_id"].as_str().map(str::to_owned),
                turn_seq: m["turn_seq"].as_i64(),
            })
        })
        .collect();
    let since = if live {
        ta_running_since(messages.clone())
    } else {
        None
    };
    let windows = ta_turn_windows(messages)
        .into_iter()
        .map(|e| CsReplyTurnWindow {
            reply_id: e.message_id,
            since: e.window.since,
            until: e.window.until,
        })
        .collect();
    // In the order they were asked, whatever order the server listed them in.
    let ordered = |indices: Vec<u32>| {
        let mut out: Vec<usize> = indices
            .into_iter()
            .map(|i| i as usize)
            .filter(|i| *i < asides.len())
            .collect();
        out.sort_by_key(|i| epoch(&asides[*i]));
        out
    };
    let by_reply = cs_asides_by_reply_indices(inputs.clone(), windows, live, since.clone())
        .into_iter()
        .map(|g| (g.reply_id, ordered(g.indices)))
        .collect();
    let live = if live {
        if since.is_some() {
            ordered(cs_asides_in_window_indices(inputs, since, None))
        } else if meta.is_empty() {
            // Turn 1 of a brand-new chat has no persisted messages in `meta`
            // until settlement; every generic aside belongs to the live turn.
            let mut out: Vec<usize> = asides
                .iter()
                .enumerate()
                .filter(|(_, a)| {
                    a["anchor_message_id"]
                        .as_str()
                        .is_none_or(|s| s.trim().is_empty())
                        && a["second_opinion"].as_bool() != Some(true)
                })
                .map(|(i, _)| i)
                .collect();
            out.sort_by_key(|i| epoch(&asides[*i]));
            out
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    Layout { by_reply, live }
}

impl Document {
    /// Whether the transcript ends in the live row: a reply being written,
    /// working, steered or stopped.
    pub(super) fn live_row(&self) -> bool {
        self.session.as_ref().is_some_and(|live| {
            self.stopped()
                || live.partial.is_some()
                || self.interruptions.steer.is_some()
                || self.orbit_visible()
                || (live.busy && !self.pending_send() && self.activity.has_steps())
        })
    }

    fn aside_layout<R>(&self, f: impl FnOnce(&Layout) -> R) -> R {
        if self.asides.is_empty() {
            return f(&Layout::default());
        }
        let live = self.live_row();
        let key = fingerprint(&self.meta, &self.asides, live);
        let mut memo = self.aside_cache.layout.borrow_mut();
        if memo.as_ref().is_none_or(|(k, _)| *k != key) {
            *memo = Some((key, layout(&self.meta, &self.asides, live)));
        }
        f(&memo.as_ref().expect("layout was just computed").1)
    }

    /// The asides asked during the turn that ended in `reply`.
    pub(super) fn reply_asides(&self, reply: &str) -> Vec<usize> {
        self.aside_layout(|l| l.by_reply.get(reply).cloned().unwrap_or_default())
    }

    /// The asides asked during the turn running now.
    pub(super) fn live_asides(&self) -> Vec<usize> {
        self.aside_layout(|l| l.live.clone())
    }

    pub(super) fn set_asides(&mut self, list: Vec<Value>) {
        if self.asides != list {
            self.asides = list;
            let ids: HashSet<&str> = self
                .asides
                .iter()
                .filter_map(|a| a["id"].as_str())
                .collect();
            self.aside_cache
                .answers
                .retain(|id, _| ids.contains(id.as_str()));
            self.scroll.invalidate();
        }
    }

    fn aside_content(&self, aside: &Value) -> CsAsideContent {
        let id = text(aside, "id");
        let key = answer_key(aside);
        let mut messages = self
            .aside_cache
            .answers
            .get(&id)
            .filter(|(k, _)| *k == key)
            .map(|(_, m)| m.clone())
            .unwrap_or_default();
        if !messages.iter().any(|m| m.role_name == "assistant")
            && let Some(preview) = aside["preview"].as_str().filter(|s| !s.trim().is_empty())
        {
            messages.push(CsAsideMessageInput {
                role_name: "assistant".into(),
                body_md: preview.to_owned(),
            });
        }
        let state = aside["state"].as_str().unwrap_or_default();
        cs_asides_content(
            messages,
            text(aside, "title"),
            state == "running",
            state == "failed",
            aside["error"].as_str().map(str::to_owned),
        )
    }
}

impl Workspace {
    /// Reads the whole question and answer of each aside shown as a live card;
    /// the list only carries a short preview. Each is read again only when its
    /// state or newest message changes.
    pub(super) fn load_aside_answers(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.pages.get_mut(i) else {
            return;
        };
        let wanted: Vec<(String, String)> = d
            .live_asides()
            .into_iter()
            .filter_map(|k| {
                let a = &d.asides[k];
                let id = a["id"].as_str().filter(|s| inspector::valid(s))?;
                Some((id.to_owned(), answer_key(a)))
            })
            .filter(|(id, key)| {
                d.aside_cache
                    .answers
                    .get(id)
                    .is_none_or(|(read, _)| read != key)
            })
            .collect::<Vec<_>>()
            .into_iter()
            .filter(|read| d.aside_cache.loading.insert(read.clone()))
            .collect();
        for (id, key) in wanted {
            self.request_background(
                Method::GET,
                format!("/api/v1/chats/{id}/messages?limit={ANSWER_PAGE}"),
                None,
                w,
                cx,
                move |ws, result, _, cx| {
                    let Some(d) = ws.pages.get_mut(i) else {
                        return;
                    };
                    d.aside_cache.loading.remove(&(id.clone(), key.clone()));
                    // A reply for a state the aside has since left is dropped.
                    let current = d
                        .asides
                        .iter()
                        .any(|a| a["id"].as_str() == Some(id.as_str()) && answer_key(a) == key);
                    let Ok(v) = result else {
                        return;
                    };
                    if !current {
                        return;
                    }
                    let messages = v["messages"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|m| CsAsideMessageInput {
                            role_name: text(m, "role"),
                            body_md: text(m, "body_md"),
                        })
                        .collect();
                    d.aside_cache.answers.insert(id, (key, messages));
                    d.scroll.invalidate();
                    cx.notify();
                },
            );
        }
    }

    /// Lines asides up with the reply text above them.
    fn aside_column(&self, i: usize) -> Div {
        div()
            .w_full()
            .max_w(px(self.hub.appearance.column()))
            .when(!self.personal_chat_view(i), |v| {
                v.pl(px(self.hub.appearance.diameter() + 10.))
            })
    }

    /// The running turn's asides, one card each in the order asked.
    pub(super) fn live_aside_cards(&self, i: usize, cx: &mut Context<Self>) -> Option<Div> {
        let cards = self.pages[i].live_asides();
        if cards.is_empty() {
            return None;
        }
        Some(
            self.aside_column(i)
                .debug_selector(|| "live-asides".into())
                .flex()
                .flex_col()
                .gap_2()
                .pt_2()
                .pb_2()
                .children(cards.into_iter().map(|k| self.aside_card(i, k, false, cx))),
        )
    }

    /// A finished reply's asides: one chip under its content that opens in place.
    pub(super) fn reply_aside_chip(
        &self,
        i: usize,
        n: usize,
        author: &str,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let d = &self.pages[i];
        let meta = d.meta.get(n)?;
        if meta["role"] != "assistant" {
            return None;
        }
        let reply = meta["id"].as_str().filter(|s| !s.is_empty())?.to_owned();
        let asides = d.reply_asides(&reply);
        if asides.is_empty() {
            return None;
        }
        let open = d.open_asides.contains(&reply);
        let count = cs_asides_count_label(asides.len() as i64);
        let worked = format!("asked while {author} worked");
        let selector = format!("asides-chip-{reply}");
        let key = reply.clone();
        let chip = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .tab_index(0)
            .role(Role::Button)
            .aria_label(format!("{count}, {worked}"))
            .aria_expanded(open)
            .cursor_pointer()
            .max_w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap_1()
            .px_2p5()
            .py(px(3.))
            .rounded_full()
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(hig::SUNKEN))
            .text_xs()
            .hover(|v| v.bg(rgb(hig::HOVER)))
            .focus(|v| v.bg(rgb(hig::SELECTED)).border_color(rgb(hig::VIOLET)))
            .child(hig::icon(Glyph::GitBranch, hig::VIOLET, 13.))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(hig::VIOLET))
                    .child(count),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(MUTED))
                    .child(format!("· {worked}")),
            )
            .child(hig::icon(
                if open {
                    Glyph::ChevronDown
                } else {
                    Glyph::ChevronRight
                },
                hig::SOFT,
                12.,
            ))
            .on_click(cx.listener(move |ws, _, _, cx| {
                let d = &mut ws.pages[i];
                if !d.open_asides.remove(&key) {
                    d.open_asides.insert(key.clone());
                }
                d.scroll.invalidate();
                cx.notify();
            }));
        Some(
            self.aside_column(i)
                .flex()
                .flex_col()
                .items_start()
                .gap_1p5()
                .pt_1()
                .pb_1()
                .child(chip)
                .when(open, |v| {
                    v.child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .children(asides.into_iter().map(|k| self.aside_card(i, k, true, cx))),
                    )
                }),
        )
    }

    /// One aside: a violet rail on a sunken card, never part of the reply.
    /// `compact` is the folded reply's row, with a link to its thread.
    fn aside_card(&self, i: usize, k: usize, compact: bool, cx: &mut Context<Self>) -> AnyElement {
        let d = &self.pages[i];
        let aside = &d.asides[k];
        let id = text(aside, "id");
        let CsAsideContent { question, status } = d.aside_content(aside);
        let answering = status == CsAsideStatus::Answering;
        let stopped = status == CsAsideStatus::Stopped;
        let failed = matches!(status, CsAsideStatus::Failed { .. });
        let (rail, label, label_color, answer) = match status {
            CsAsideStatus::Answered { body } => (
                hig::VIOLET,
                time(aside).map_or_else(|| "Answered".into(), |t| format!("Answered · {t}")),
                hig::SOFT,
                Some(body),
            ),
            CsAsideStatus::Failed { reason } => {
                (hig::RED, "Failed".to_owned(), hig::RED, Some(reason))
            }
            CsAsideStatus::Answering => (hig::VIOLET, "Answering".into(), hig::VIOLET, None),
            CsAsideStatus::Stopped => (hig::SOFT, "Stopped".into(), hig::SOFT, None),
        };
        // A folded row reads best from the server's plain-text preview.
        let answer = if compact && !failed {
            aside["preview"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .or(answer)
        } else {
            answer
        };
        let selector = format!("{}-{id}", if compact { "aside-row" } else { "aside-card" });
        let header = div()
            .flex()
            .items_center()
            .gap_1p5()
            .text_xs()
            .child(hig::icon(Glyph::GitBranch, hig::VIOLET, 12.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(hig::VIOLET))
                    .child("Aside"),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_color(rgb(label_color))
                    .when(answering, |v| {
                        v.child(div().size(px(6.)).rounded_full().bg(rgb(hig::VIOLET)))
                    })
                    .child(label),
            )
            .when(compact && inspector::valid(&id), |v| {
                let open = id.clone();
                v.child(
                    Button::new(SharedString::from(format!("aside-open-{id}")))
                        .xsmall()
                        .ghost()
                        .text_color(rgb(hig::BLUE))
                        .label("Open thread →")
                        .tooltip("Open this aside in Threads")
                        .accessibility_label(format!("Open thread: {question}"))
                        .debug_selector({
                            let id = id.clone();
                            move || format!("aside-open-{id}")
                        })
                        .on_click(
                            cx.listener(move |ws, _, w, cx| ws.open_thread(i, open.clone(), w, cx)),
                        ),
                )
            });
        let question = div()
            .w_full()
            .min_w_0()
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(if stopped { MUTED } else { TEXT }))
            .when(compact, |v| v.truncate())
            .child(question);
        let answer = answer.filter(|s| !s.trim().is_empty()).map(|body| {
            let v = div().w_full().min_w_0().text_sm().text_color(rgb(MUTED));
            if compact {
                v.whitespace_normal()
                    .line_clamp(2)
                    .text_ellipsis()
                    .child(body)
                    .into_any_element()
            } else if failed {
                v.child(body).into_any_element()
            } else {
                v.child(TextView::markdown(
                    SharedString::from(format!("aside-answer-{id}")),
                    body,
                ))
                .into_any_element()
            }
        });
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(if compact { 2. } else { 4. }))
            .px(px(if compact { 10. } else { 12. }))
            .py(px(if compact { 6. } else { 10. }))
            .bg(rgb(hig::SUNKEN))
            .rounded_r(px(8.))
            .border_l_2()
            .border_color(rgb(rail))
            .child(header)
            .child(question)
            .children(answer)
            .into_any_element()
    }

    /// The composer's note while asides are answering.
    pub(super) fn asides_running(&self, i: usize) -> Option<Div> {
        let running = self.pages[i]
            .asides
            .iter()
            .filter(|a| a["state"] == "running")
            .count();
        (running > 0).then(|| {
            div()
                .debug_selector(|| "asides-running".into())
                .flex()
                .items_center()
                .gap_1()
                .text_xs()
                .text_color(rgb(hig::VIOLET))
                .child(hig::icon(Glyph::GitBranch, hig::VIOLET, 12.))
                .child(format!("{running} of {RUNNING_CAP} asides running"))
        })
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[path = "asides_tests.rs"]
mod tests;
