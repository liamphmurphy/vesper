//! Persona Stream presentation, live task drawer, and grounded task suggestions.
//!
//! A regular chat is a bounded topic; a Persona Stream is a continuous channel
//! with live presence, day dividers, quiet-check proof, rollover transparency,
//! and an interactive drawer wired to `/api/v1/chats/{id}/tasks` and
//! `/api/v1/personas/{id}/stream/suggestions`.

use super::*;
use crate::shell::{character, style as hig};
use gpui_kit_assets::IconName as Glyph;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use vesper_client_chat::chat::wisps::{wp_is_finished, wp_needs_you, wp_status_label};
use vesper_client_scenes::character::ScCharacterState;
use vesper_transport::Method;

#[cfg(all(test, feature = "snapshots"))]
mod tests;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum StreamDrawerTab {
    #[default]
    Tasks,
    Ideas,
    Context,
}

#[derive(Default)]
pub(super) struct StreamState {
    pub(super) drawer_open: bool,
    pub(super) drawer_tab: StreamDrawerTab,
    pub(super) task_mode: bool,
    pub(super) tasks: Vec<Value>,
    pub(super) tasks_loaded: bool,
    pub(super) tasks_loading: bool,
    pub(super) tasks_failed: bool,
    pub(super) tasks_serial: u64,
    pub(super) suggestions: Value,
    pub(super) suggestions_loading: bool,
    pub(super) suggestions_failed: bool,
    pub(super) suggestions_serial: u64,
    pub(super) dismissed_suggestions: BTreeSet<String>,
    pub(super) show_quiet_log: bool,
    pub(super) show_rollover_detail: bool,
    pub(super) writing_task: Option<String>,
    pub(super) task_error: Option<String>,
}

impl Document {
    pub(super) fn is_stream(&self) -> bool {
        self.extra["is_stream"] == true
    }

    pub(super) fn stream_empty_arrival(&self) -> bool {
        self.is_stream()
            && !self.deleted
            && !self.archived
            && self.page.messages.is_empty()
            && self.outgoing.is_none()
            && self
                .session
                .as_ref()
                .is_none_or(|s| !s.busy && s.partial.is_none() && s.proposal.is_none())
    }
}

fn str_field<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && !id.contains(['/', '?', '#', '%'])
}

fn format_local_time(raw: &str) -> Option<String> {
    let ts = raw.parse::<jiff::Timestamp>().ok()?;
    Some(
        ts.to_zoned(jiff::tz::TimeZone::system())
            .strftime("%b %-d, %-I:%M %p")
            .to_string(),
    )
}

fn local_date(raw: &str) -> Option<jiff::civil::Date> {
    let ts = raw.parse::<jiff::Timestamp>().ok()?;
    Some(ts.to_zoned(jiff::tz::TimeZone::system()).date())
}

fn format_day_label(day: jiff::civil::Date, today: jiff::civil::Date) -> String {
    if day == today {
        "Today".to_owned()
    } else if today.yesterday().ok() == Some(day) {
        "Yesterday".to_owned()
    } else if day.year() == today.year() {
        day.strftime("%B %-d").to_string()
    } else {
        day.strftime("%b %-d, %Y").to_string()
    }
}

fn task_is_running(task: &Value) -> bool {
    matches!(
        str_field(task, "status"),
        "running_worker" | "verifying" | "countdown_next"
    )
}

fn task_is_sleeping(task: &Value) -> bool {
    str_field(task, "status") == "paused_user"
}

fn task_needs_attention(task: &Value) -> bool {
    wp_needs_you(str_field(task, "status").to_owned())
}

fn task_finished(task: &Value) -> bool {
    wp_is_finished(str_field(task, "status").to_owned())
}

fn task_status_label(task: &Value) -> String {
    wp_status_label(
        str_field(task, "status").to_owned(),
        task["last_verdict"].as_str().map(str::to_owned),
    )
}

/// Formats an outgoing message when the stream composer is in `Start task` mode.
pub(super) fn format_task_mode_prompt(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed
        .to_lowercase()
        .starts_with("set up a background task")
    {
        trimmed.to_owned()
    } else {
        format!("Set up a background task: {trimmed}")
    }
}

impl Workspace {
    fn stream_persona_id(&self, index: usize) -> Option<String> {
        let d = self.pages.get(index)?;
        if let Some(id) = d
            .options
            .persona
            .as_deref()
            .filter(|s| valid_id(s))
            .map(str::to_owned)
        {
            return Some(id);
        }
        if let Some(id) = d.extra["persona"]["id"]
            .as_str()
            .filter(|s| valid_id(s))
            .map(str::to_owned)
        {
            return Some(id);
        }
        let speaker = d.speaker(self.account.demo);
        self.personas
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(&speaker) && valid_id(&p.id))
            .map(|p| p.id.clone())
    }

    fn stream_tasks_for(&self, index: usize) -> Vec<Value> {
        let d = &self.pages[index];
        if d.stream.tasks_loaded || !d.stream.tasks.is_empty() {
            return d.stream.tasks.clone();
        }
        let Some(pid) = self.stream_persona_id(index) else {
            return Vec::new();
        };
        self.wisp_rows()
            .filter(|t| t["worker_persona_id"].as_str() == Some(pid.as_str()) && !task_finished(t))
            .cloned()
            .collect()
    }

    fn visible_stream_suggestions(&self, index: usize) -> Vec<Value> {
        let d = &self.pages[index];
        d.stream.suggestions["suggestions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| {
                let id = str_field(s, "id");
                !id.is_empty() && !d.stream.dismissed_suggestions.contains(id)
            })
            .cloned()
            .collect()
    }

    pub(super) fn refresh_stream_data(
        &mut self,
        index: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.client.is_none() || self.pages.get(index).is_none_or(|d| !d.is_stream()) {
            return;
        }
        self.refresh_stream_tasks(index, w, cx);
        let d = &self.pages[index];
        if d.stream.suggestions.is_null() || d.stream.suggestions_failed {
            self.refresh_stream_suggestions(index, w, cx);
        }
    }

    pub(super) fn refresh_stream_tasks(
        &mut self,
        index: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(chat_id) = self
            .pages
            .get(index)
            .filter(|d| d.is_stream())
            .and_then(|d| d.existing.clone())
            .filter(|id| valid_id(id))
        else {
            return;
        };
        if self.client.is_none() {
            return;
        }
        let d = &mut self.pages[index];
        d.stream.tasks_serial += 1;
        let serial = d.stream.tasks_serial;
        let editor = d.editor.entity_id();
        d.stream.tasks_loading = true;
        d.stream.tasks_failed = false;
        self.request(
            Method::GET,
            format!("/api/v1/chats/{chat_id}/tasks?include_finished=false"),
            None,
            w,
            cx,
            move |ws, result, _, _| {
                let Some(d) = ws.pages.get_mut(index) else {
                    return;
                };
                if d.editor.entity_id() != editor || d.stream.tasks_serial != serial {
                    return;
                }
                d.stream.tasks_loading = false;
                match result {
                    Ok(data) if data["tasks"].is_array() => {
                        d.stream.tasks = data["tasks"].as_array().cloned().unwrap_or_default();
                        d.stream.tasks_loaded = true;
                        d.stream.tasks_failed = false;
                    }
                    _ => {
                        d.stream.tasks_failed = true;
                    }
                }
            },
        );
    }

    pub(super) fn refresh_stream_suggestions(
        &mut self,
        index: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(persona_id) = self.stream_persona_id(index) else {
            return;
        };
        if self.client.is_none() || self.pages.get(index).is_none_or(|d| !d.is_stream()) {
            return;
        }
        let d = &mut self.pages[index];
        d.stream.suggestions_serial += 1;
        let serial = d.stream.suggestions_serial;
        let editor = d.editor.entity_id();
        d.stream.suggestions_loading = true;
        d.stream.suggestions_failed = false;
        self.request(
            Method::GET,
            format!("/api/v1/personas/{persona_id}/stream/suggestions"),
            None,
            w,
            cx,
            move |ws, result, _, _| {
                let Some(d) = ws.pages.get_mut(index) else {
                    return;
                };
                if d.editor.entity_id() != editor || d.stream.suggestions_serial != serial {
                    return;
                }
                d.stream.suggestions_loading = false;
                match result {
                    Ok(data) if data["suggestions"].is_array() => {
                        d.stream.suggestions = data;
                        d.stream.suggestions_failed = false;
                    }
                    _ => {
                        d.stream.suggestions_failed = true;
                    }
                }
            },
        );
    }

    fn apply_suggestion_to_composer(
        &mut self,
        index: usize,
        prompt: String,
        send_now: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(d) = self.pages.get_mut(index) else {
            return;
        };
        d.stream.task_mode = true;
        d.editor.update(cx, |state, cx| {
            let old = state.value();
            let value = if send_now || old.trim().is_empty() {
                prompt.clone()
            } else {
                format!("{old}\n\n{prompt}")
            };
            state.set_value(value, w, cx);
            state.focus(w, cx);
        });
        cx.notify();
        if send_now && self.nav.current() == index {
            self.send(w, cx);
        }
    }

    fn stream_task_action(
        &mut self,
        index: usize,
        task_id: String,
        action: &'static str,
        body: Option<Value>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !valid_id(&task_id) || self.client.is_none() {
            return;
        }
        let Some(d) = self.pages.get_mut(index) else {
            return;
        };
        if d.stream.writing_task.is_some() {
            return;
        }
        d.stream.writing_task = Some(task_id.clone());
        d.stream.task_error = None;
        let editor = d.editor.entity_id();
        let path = format!("/api/v1/goals/{task_id}/{action}");
        self.request(Method::POST, path, body, w, cx, move |ws, result, w, cx| {
            let Some(d) = ws.pages.get_mut(index) else {
                return;
            };
            if d.editor.entity_id() != editor {
                return;
            }
            d.stream.writing_task = None;
            match result {
                Ok(updated) if updated["id"] == task_id => {
                    if let Some(row) = d.stream.tasks.iter_mut().find(|t| t["id"] == task_id) {
                        for key in ["status", "last_summary", "last_verdict", "next_wake_at"] {
                            if let Some(val) = updated.get(key) {
                                row[key] = val.clone();
                            }
                        }
                    }
                    d.stream.task_error = None;
                }
                Err(reason) => {
                    d.stream.task_error = Some(reason.to_owned());
                }
                _ => {
                    d.stream.task_error = Some("Could not update background task.".to_owned());
                }
            }
            ws.refresh_stream_tasks(index, w, cx);
            ws.refresh_visible_wisps(w, cx);
        });
    }

    pub(super) fn stream_day_divider(&self, index: usize, n: usize) -> Option<Div> {
        let d = &self.pages[index];
        if !d.is_stream() {
            return None;
        }
        let current_day = d
            .meta
            .get(n)
            .and_then(|m| m["created_at"].as_str())
            .and_then(local_date)?;
        if n > 0
            && let Some(prev_day) = d
                .meta
                .get(n - 1)
                .and_then(|m| m["created_at"].as_str())
                .and_then(local_date)
            && prev_day == current_day
        {
            return None;
        }
        let today = jiff::Timestamp::now()
            .to_zoned(jiff::tz::TimeZone::system())
            .date();
        let label = format_day_label(current_day, today);
        Some(
            div()
                .debug_selector(move || format!("stream-day-divider-{n}"))
                .w_full()
                .flex()
                .items_center()
                .gap_3()
                .my_2()
                .child(div().flex_1().h(px(1.)).bg(rgb(hig::LINE)))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(hig::SOFT))
                        .child(label),
                )
                .child(div().flex_1().h(px(1.)).bg(rgb(hig::LINE))),
        )
    }

    pub(super) fn stream_header(&self, index: usize, small: bool, cx: &mut Context<Self>) -> Div {
        let d = &self.pages[index];
        let speaker = d.speaker(self.account.demo);
        let portrait = self.portraits.get(&speaker).unwrap_or(&Value::Null);
        let tasks = self.stream_tasks_for(index);
        let active_tasks: Vec<_> = tasks.iter().filter(|t| !task_is_sleeping(t)).collect();
        let needs_count = active_tasks
            .iter()
            .filter(|t| task_needs_attention(t))
            .count();
        let running_count = active_tasks.iter().filter(|t| task_is_running(t)).count();
        let busy = d.session.as_ref().is_some_and(|s| s.busy) || running_count > 0;
        let ideas_count = self.visible_stream_suggestions(index).len();

        let char_state = if needs_count > 0 {
            ScCharacterState::NeedsYou
        } else if busy {
            ScCharacterState::Creating
        } else {
            ScCharacterState::Idle
        };

        let (dot_color, status_text) = if needs_count > 0 {
            (
                hig::ORANGE,
                format!(
                    "Watching {} · {} needs you",
                    active_tasks.len(),
                    needs_count
                ),
            )
        } else if busy {
            (hig::BLUE, "Active now · you can keep chatting".to_owned())
        } else if !active_tasks.is_empty() {
            (
                hig::GREEN,
                format!("Watching {} in background · Quiet", active_tasks.len()),
            )
        } else if ideas_count > 0 {
            (
                hig::SOFT,
                format!("Quiet · {ideas_count} task ideas available"),
            )
        } else {
            (hig::SOFT, "Continuous stream · Ready".to_owned())
        };

        let compact = small || self.pane_width < 640. * self.interface_scale;
        let ideas_open = d.stream.drawer_open && d.stream.drawer_tab == StreamDrawerTab::Ideas;
        let tasks_open = d.stream.drawer_open && d.stream.drawer_tab == StreamDrawerTab::Tasks;

        div()
            .debug_selector(|| "stream-header".into())
            .flex_shrink_0()
            .w_full()
            .px_4()
            .py(px(10.))
            .bg(rgb(hig::CHROME))
            .border_b_1()
            .border_color(rgb(BORDER))
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .flex_wrap()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .min_w_0()
                    .child(character::sized_portrait(
                        index, &speaker, portrait, char_state, 36.,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_size(px(15.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(TEXT))
                                            .truncate()
                                            .child(speaker),
                                    )
                                    .child(
                                        div()
                                            .px(px(7.))
                                            .py(px(1.))
                                            .rounded_full()
                                            .bg(rgb(hig::SELECTED))
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(hig::BLUE))
                                            .child("Stream"),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(px(12.))
                                    .text_color(rgb(if needs_count > 0 {
                                        hig::ORANGE
                                    } else {
                                        MUTED
                                    }))
                                    .child(
                                        div()
                                            .flex_none()
                                            .size(px(7.))
                                            .rounded_full()
                                            .bg(rgb(dot_color)),
                                    )
                                    .child(status_text),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("stream-ideas-btn")
                            .debug_selector(|| "stream-ideas-btn".into())
                            .small()
                            .ghost()
                            .icon(Glyph::Sparkles)
                            .label(if compact {
                                if ideas_count > 0 {
                                    format!("{ideas_count}")
                                } else {
                                    "Ideas".to_owned()
                                }
                            } else if ideas_count > 0 {
                                format!("Ideas ({ideas_count})")
                            } else {
                                "Ideas".to_owned()
                            })
                            .tooltip("Background task suggestions for this persona")
                            .accessibility_label("Open task suggestions")
                            .when(ideas_open, |b| {
                                b.bg(rgb(hig::SELECTED)).text_color(rgb(hig::BLUE))
                            })
                            .on_click(cx.listener(move |ws, _, w, cx| {
                                let d = &mut ws.pages[index];
                                let toggle_off = d.stream.drawer_open
                                    && d.stream.drawer_tab == StreamDrawerTab::Ideas;
                                d.stream.drawer_open = !toggle_off;
                                d.stream.drawer_tab = StreamDrawerTab::Ideas;
                                if d.stream.drawer_open && d.stream.suggestions.is_null() {
                                    ws.refresh_stream_suggestions(index, w, cx);
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("stream-tasks-btn")
                            .debug_selector(|| "stream-tasks-btn".into())
                            .small()
                            .ghost()
                            .icon(Glyph::Inbox)
                            .label(if compact {
                                format!("{}", tasks.len())
                            } else {
                                format!("Tasks ({})", tasks.len())
                            })
                            .tooltip("Active background tasks owned by this stream")
                            .accessibility_label("Open stream background tasks")
                            .when(tasks_open, |b| {
                                b.bg(rgb(hig::SELECTED)).text_color(rgb(hig::BLUE))
                            })
                            .when(!tasks_open && needs_count > 0, |b| {
                                b.bg(rgb(hig::CAUTION)).text_color(rgb(hig::ORANGE))
                            })
                            .on_click(cx.listener(move |ws, _, w, cx| {
                                let d = &mut ws.pages[index];
                                let toggle_off = d.stream.drawer_open
                                    && d.stream.drawer_tab == StreamDrawerTab::Tasks;
                                d.stream.drawer_open = !toggle_off;
                                d.stream.drawer_tab = StreamDrawerTab::Tasks;
                                if d.stream.drawer_open {
                                    ws.refresh_stream_tasks(index, w, cx);
                                }
                                cx.notify();
                            })),
                    ),
            )
    }

    pub(super) fn stream_ribbon(&self, index: usize, cx: &mut Context<Self>) -> Option<Div> {
        let tasks = self.stream_tasks_for(index);
        let needs = tasks
            .iter()
            .filter(|t| !task_is_sleeping(t) && task_needs_attention(t))
            .count();
        let running = tasks
            .iter()
            .find(|t| !task_is_sleeping(t) && task_is_running(t));

        if needs > 0 {
            let speaker = self.pages[index].speaker(self.account.demo);
            return Some(
                div()
                    .debug_selector(|| "stream-attention-ribbon".into())
                    .flex_shrink_0()
                    .w_full()
                    .px_4()
                    .py(px(7.))
                    .bg(rgb(hig::CAUTION))
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(px(12.5))
                            .text_color(rgb(hig::ORANGE))
                            .font_weight(FontWeight::MEDIUM)
                            .child(hig::icon(Glyph::CircleAlert, hig::ORANGE, 14.))
                            .child(format!(
                                "{speaker} has {} waiting for your review.",
                                hig::count(needs as i64, "background task", "background tasks")
                            )),
                    )
                    .child(
                        Button::new("stream-ribbon-open")
                            .small()
                            .ghost()
                            .label("Review tasks")
                            .tooltip("Open tasks drawer")
                            .accessibility_label("Open tasks drawer")
                            .on_click(cx.listener(move |ws, _, _, cx| {
                                let d = &mut ws.pages[index];
                                d.stream.drawer_open = true;
                                d.stream.drawer_tab = StreamDrawerTab::Tasks;
                                cx.notify();
                            })),
                    ),
            );
        }

        if let Some(task) = running {
            let title = str_field(task, "title");
            let label = if title.is_empty() {
                "Background task running — you can keep chatting below.".to_owned()
            } else {
                format!("Running in background: {title} — you can keep chatting below.")
            };
            return Some(
                div()
                    .debug_selector(|| "stream-working-ribbon".into())
                    .flex_shrink_0()
                    .w_full()
                    .px_4()
                    .py(px(7.))
                    .bg(rgb(hig::SELECTED))
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(12.5))
                    .text_color(rgb(hig::BLUE))
                    .child(hig::icon(Glyph::CircleDashed, hig::BLUE, 14.))
                    .child(label),
            );
        }

        None
    }

    pub(super) fn stream_timeline_pills(
        &self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let d = &self.pages[index];
        let tasks = self.stream_tasks_for(index);
        let quiet_tasks: Vec<_> = tasks
            .iter()
            .filter(|t| {
                !task_is_sleeping(t) && str_field(t, "last_verdict").eq_ignore_ascii_case("quiet")
            })
            .collect();
        let rolled_at = d.extra["stream_session_rolled_at"]
            .as_str()
            .and_then(format_local_time);

        if quiet_tasks.is_empty() && rolled_at.is_none() {
            return None;
        }

        let mut stack = div()
            .flex_shrink_0()
            .w_full()
            .px_6()
            .pt_2()
            .flex()
            .flex_col()
            .items_center()
            .gap_2();

        if !quiet_tasks.is_empty() {
            let expanded = d.stream.show_quiet_log;
            let count = quiet_tasks.len();
            let mut card = div()
                .debug_selector(|| "stream-quiet-rollup".into())
                .w_full()
                .max_w(px(self.chat_column(index)))
                .px_3()
                .py(px(7.))
                .rounded(px(10.))
                .bg(rgb(SURFACE))
                .border_1()
                .border_color(rgb(BORDER))
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_size(px(12.5))
                                .text_color(rgb(MUTED))
                                .child(div().size(px(7.)).rounded_full().bg(rgb(hig::GREEN)))
                                .child(format!(
                                    "{} · All clear",
                                    hig::count(count as i64, "quiet check", "quiet checks")
                                )),
                        )
                        .child(
                            Button::new("toggle-quiet-rollup")
                                .small()
                                .ghost()
                                .label(if expanded { "Hide" } else { "View checks" })
                                .tooltip("Toggle quiet check summaries")
                                .accessibility_label("Toggle quiet check summaries")
                                .on_click(cx.listener(move |ws, _, _, cx| {
                                    ws.pages[index].stream.show_quiet_log =
                                        !ws.pages[index].stream.show_quiet_log;
                                    cx.notify();
                                })),
                        ),
                );
            if expanded {
                let mut list = div()
                    .pt_2()
                    .border_t_1()
                    .border_color(rgb(hig::LINE))
                    .flex()
                    .flex_col()
                    .gap_1();
                for t in quiet_tasks {
                    let title = str_field(t, "title");
                    let summary = str_field(t, "last_summary");
                    let line = if summary.is_empty() {
                        format!("• {title} — stayed quiet")
                    } else {
                        format!("• {title}: {summary}")
                    };
                    list = list.child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(hig::SOFT))
                            .child(line),
                    );
                }
                card = card.child(list);
            }
            stack = stack.child(card);
        }

        if let Some(rolled) = rolled_at {
            let expanded = d.stream.show_rollover_detail;
            let mut pill =
                div()
                    .debug_selector(|| "stream-rollover-pill".into())
                    .w_full()
                    .max_w(px(self.chat_column(index)))
                    .px_3()
                    .py(px(6.))
                    .rounded(px(10.))
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(hig::LINE))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(div().text_size(px(12.)).text_color(rgb(hig::SOFT)).child(
                                format!(
                                    "Fresh context · {rolled} · recent turns & active tasks carried"
                                ),
                            ))
                            .child(
                                Button::new("toggle-rollover-detail")
                                    .small()
                                    .ghost()
                                    .label(if expanded { "Hide" } else { "Details" })
                                    .tooltip("View rollover details")
                                    .accessibility_label("View rollover details")
                                    .on_click(cx.listener(move |ws, _, _, cx| {
                                        ws.pages[index].stream.show_rollover_detail =
                                            !ws.pages[index].stream.show_rollover_detail;
                                        cx.notify();
                                    })),
                            ),
                    );
            if expanded {
                pill = pill.child(
                    div()
                        .pt_2()
                        .border_t_1()
                        .border_color(rgb(hig::LINE))
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child("Persona Streams start a clean context window at midnight or after 4 hours idle. Bookmarks, active background tasks, and recent turns carry forward; older turns remain searchable."),
                );
            }
            stack = stack.child(pill);
        }

        Some(stack)
    }

    pub(super) fn stream_empty_state(
        &self,
        index: usize,
        small: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let d = &self.pages[index];
        let speaker = d.speaker(self.account.demo);
        let portrait = self.portraits.get(&speaker).unwrap_or(&Value::Null);
        let narrow = small || self.pane_width < 680. * self.interface_scale;
        let sources: Vec<String> = d.stream.suggestions["connected_sources"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        let ideas = self.visible_stream_suggestions(index);
        let tasks_enabled = d.stream.suggestions["tasks_enabled"]
            .as_bool()
            .unwrap_or(true);

        let mut body = div()
            .debug_selector(|| "stream-empty-state".into())
            .w_full()
            .max_w(px(720.))
            .mx_auto()
            .px_6()
            .py_6()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .text_center()
                    .gap_2()
                    .child(
                        div()
                            .size(px(58.))
                            .rounded_full()
                            .bg(rgb(hig::SELECTED))
                            .border_1()
                            .border_color(rgb(hig::VIOLET))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(character::sized_portrait(
                                index,
                                &speaker,
                                portrait,
                                ScCharacterState::Idle,
                                52.,
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(if narrow { 20. } else { 24. }))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .child(format!("{speaker}’s Stream")),
                    )
                    .child(
                        div()
                            .max_w(px(520.))
                            .text_size(px(14.))
                            .text_color(rgb(MUTED))
                            .child("Your continuous channel with this persona. Chat anytime, or turn on a quiet background watch that only interrupts when you're needed."),
                    )
                    .when(!sources.is_empty(), |v| {
                        let mut chips = div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_wrap()
                            .gap_2()
                            .pt_1();
                        for src in sources {
                            chips = chips.child(
                                div()
                                    .px_2()
                                    .py(px(2.))
                                    .rounded(px(6.))
                                    .bg(rgb(hig::RAISED))
                                    .border_1()
                                    .border_color(rgb(hig::LINE))
                                    .text_size(px(12.))
                                    .text_color(rgb(MUTED))
                                    .child(src),
                            );
                        }
                        v.child(chips)
                    }),
            );

        // Grounded task suggestions section
        let mut section = div()
            .flex()
            .flex_col()
            .gap_3()
            .pt_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .pb_1()
                    .border_b_1()
                    .border_color(rgb(hig::LINE))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(TEXT))
                                    .child(format!("Tasks {speaker} can run for you")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(hig::SOFT))
                                    .child("Grounded in your connected sources — read-only unless you approve a capability."),
                            ),
                    )
                    .child(
                        Button::new("stream-refresh-ideas")
                            .debug_selector(|| "stream-refresh-ideas".into())
                            .small()
                            .ghost()
                            .label("Refresh")
                            .tooltip("Reload task suggestions")
                            .accessibility_label("Reload task suggestions")
                            .on_click(cx.listener(move |ws, _, w, cx| {
                                ws.pages[index].stream.dismissed_suggestions.clear();
                                ws.refresh_stream_suggestions(index, w, cx);
                                cx.notify();
                            })),
                    ),
            );

        if !tasks_enabled {
            section = section.child(
                div()
                    .p_3()
                    .rounded(px(10.))
                    .bg(rgb(hig::CAUTION))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(rgb(hig::ORANGE))
                            .child("Background tasks are turned off. Enable them in Settings to run watches automatically."),
                    )
                    .child(
                        Button::new("stream-enable-tasks")
                            .small()
                            .label("Background Tasks Settings")
                            .tooltip("Open Background Tasks settings")
                            .accessibility_label("Open Background Tasks settings")
                            .on_click(cx.listener(|ws, _, w, cx| {
                                ws.hub_open("/settings/tasks", w, cx);
                            })),
                    ),
            );
        }

        if d.stream.suggestions_loading && ideas.is_empty() {
            section = section.child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(MUTED))
                    .child("Loading grounded task ideas…"),
            );
        } else if d.stream.suggestions_failed && ideas.is_empty() {
            section = section.child(
                div()
                    .p_3()
                    .rounded(px(10.))
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(rgb(MUTED))
                            .child("Couldn’t load task suggestions right now."),
                    )
                    .child(
                        Button::new("stream-retry-ideas")
                            .debug_selector(|| "stream-retry-ideas".into())
                            .small()
                            .label("Retry")
                            .tooltip("Retry loading task suggestions")
                            .accessibility_label("Retry loading task suggestions")
                            .on_click(cx.listener(move |ws, _, w, cx| {
                                ws.refresh_stream_suggestions(index, w, cx);
                            })),
                    ),
            );
        } else if ideas.is_empty() {
            section = section.child(
                div()
                    .p_3()
                    .rounded(px(10.))
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .text_size(px(13.))
                    .text_color(rgb(MUTED))
                    .child("No remaining suggestions — type below in Start task mode or click Refresh to bring ideas back."),
            );
        } else {
            let mut grid = div()
                .w_full()
                .grid()
                .grid_cols(if narrow { 1 } else { 2 })
                .gap_3();
            for (k, idea) in ideas.into_iter().enumerate() {
                grid = grid.child(self.suggestion_card(index, k, &idea, false, cx));
            }
            section = section.child(grid);
        }

        body = body.child(section);

        div().flex_1().min_h_0().w_full().child(
            div()
                .id(("stream-empty-scroll", index))
                .size_full()
                .overflow_y_scroll()
                .child(body),
        )
    }

    fn suggestion_card(
        &self,
        index: usize,
        k: usize,
        idea: &Value,
        in_drawer: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = str_field(idea, "id").to_owned();
        let why = str_field(idea, "why").to_owned();
        let title = str_field(idea, "title").to_owned();
        let desc = str_field(idea, "description").to_owned();
        let trigger = str_field(idea, "trigger").to_owned();
        let perms = str_field(idea, "permissions").to_owned();
        let budget = str_field(idea, "budget_cap").to_owned();
        let prompt = str_field(idea, "prompt").to_owned();

        let prefix = if in_drawer { "drawer" } else { "empty" };
        let start_prompt = prompt.clone();
        let tune_prompt = prompt;
        let drop_id = id.clone();
        let card_selector = format!("stream-idea-{prefix}-{id}");
        let start_selector = format!("stream-idea-start-{prefix}-{id}");
        let tune_selector = format!("stream-idea-tune-{prefix}-{id}");
        let drop_selector = format!("stream-idea-drop-{prefix}-{id}");

        let spec_pill = |text: String| {
            div()
                .px(px(7.))
                .py(px(2.))
                .rounded(px(6.))
                .bg(rgb(hig::RAISED))
                .border_1()
                .border_color(rgb(hig::LINE))
                .text_size(px(12.))
                .text_color(rgb(MUTED))
                .child(text)
        };

        div()
            .debug_selector(move || card_selector.clone())
            .p_3()
            .rounded(px(12.))
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER))
            .flex()
            .flex_col()
            .gap_2()
            .when(!why.is_empty(), |v| {
                v.child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(hig::BLUE))
                        .child(why),
                )
            })
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(TEXT))
                    .child(title),
            )
            .child(div().text_size(px(13.)).text_color(rgb(MUTED)).child(desc))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(6.))
                    .when(!trigger.is_empty(), |v| v.child(spec_pill(trigger)))
                    .when(!perms.is_empty(), |v| v.child(spec_pill(perms)))
                    .when(!budget.is_empty(), |v| {
                        v.child(spec_pill(format!("Cap {budget}")))
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .pt_1()
                    .child(
                        Button::new((
                            if in_drawer {
                                "idea-start-drawer"
                            } else {
                                "idea-start-empty"
                            },
                            k,
                        ))
                        .debug_selector(move || start_selector.clone())
                        .small()
                        .primary()
                        .label("Start watching")
                        .tooltip("Propose this background task in the stream")
                        .accessibility_label("Start watching this suggested task")
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            ws.apply_suggestion_to_composer(
                                index,
                                start_prompt.clone(),
                                true,
                                w,
                                cx,
                            );
                        })),
                    )
                    .child(
                        Button::new((
                            if in_drawer {
                                "idea-tune-drawer"
                            } else {
                                "idea-tune-empty"
                            },
                            k,
                        ))
                        .debug_selector(move || tune_selector.clone())
                        .small()
                        .label("Customize")
                        .tooltip("Prefill in composer without sending")
                        .accessibility_label("Customize this suggested task in composer")
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            ws.apply_suggestion_to_composer(
                                index,
                                tune_prompt.clone(),
                                false,
                                w,
                                cx,
                            );
                        })),
                    )
                    .child(
                        Button::new((
                            if in_drawer {
                                "idea-drop-drawer"
                            } else {
                                "idea-drop-empty"
                            },
                            k,
                        ))
                        .debug_selector(move || drop_selector.clone())
                        .small()
                        .ghost()
                        .label("Dismiss")
                        .tooltip("Hide this suggestion")
                        .accessibility_label("Dismiss this suggested task")
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            ws.pages[index]
                                .stream
                                .dismissed_suggestions
                                .insert(drop_id.clone());
                            cx.notify();
                        })),
                    ),
            )
    }

    pub(super) fn stream_drawer(&self, index: usize, small: bool, cx: &mut Context<Self>) -> Div {
        let d = &self.pages[index];
        let speaker = d.speaker(self.account.demo);
        let tab = d.stream.drawer_tab;
        let width = if small || self.pane_width < 760. * self.interface_scale {
            280.
        } else {
            336.
        };

        let content = match tab {
            StreamDrawerTab::Tasks => self.stream_drawer_tasks(index, cx),
            StreamDrawerTab::Ideas => self.stream_drawer_ideas(index, cx),
            StreamDrawerTab::Context => self.stream_drawer_context(index),
        };

        let tab_btn = |which: StreamDrawerTab,
                       label: &'static str,
                       sel: &'static str,
                       cx: &mut Context<Self>| {
            let active = tab == which;
            Button::new(sel)
                .debug_selector(move || sel.into())
                .small()
                .ghost()
                .flex_1()
                .label(label)
                .tooltip(label)
                .accessibility_label(label)
                .when(active, |b| {
                    b.bg(rgb(hig::SELECTED))
                        .text_color(rgb(hig::BLUE))
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .on_click(cx.listener(move |ws, _, w, cx| {
                    ws.pages[index].stream.drawer_tab = which;
                    if which == StreamDrawerTab::Tasks {
                        ws.refresh_stream_tasks(index, w, cx);
                    } else if which == StreamDrawerTab::Ideas
                        && ws.pages[index].stream.suggestions.is_null()
                    {
                        ws.refresh_stream_suggestions(index, w, cx);
                    }
                    cx.notify();
                }))
        };
        let tasks_tab = tab_btn(StreamDrawerTab::Tasks, "Tasks", "stream-tab-tasks", cx);
        let ideas_tab = tab_btn(StreamDrawerTab::Ideas, "Ideas", "stream-tab-ideas", cx);
        let context_tab = tab_btn(
            StreamDrawerTab::Context,
            "Context",
            "stream-tab-context",
            cx,
        );

        div()
            .debug_selector(|| "stream-drawer".into())
            .flex_shrink_0()
            .w(px(width))
            .h_full()
            .bg(rgb(hig::CHROME))
            .border_l_1()
            .border_color(rgb(BORDER))
            .flex()
            .flex_col()
            .child(
                div()
                    .px_3()
                    .py(px(10.))
                    .border_b_1()
                    .border_color(rgb(hig::LINE))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .truncate()
                            .child(format!("{speaker} · Stream")),
                    )
                    .child(
                        Button::new("stream-drawer-close")
                            .debug_selector(|| "stream-drawer-close".into())
                            .small()
                            .ghost()
                            .icon(IconName::Close)
                            .tooltip("Close stream drawer")
                            .accessibility_label("Close stream drawer")
                            .on_click(cx.listener(move |ws, _, _, cx| {
                                ws.pages[index].stream.drawer_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(hig::LINE))
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(tasks_tab)
                    .child(ideas_tab)
                    .child(context_tab),
            )
            .child(
                div()
                    .id(("stream-drawer-scroll", index))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_3()
                    .child(content),
            )
    }

    fn stream_drawer_tasks(&self, index: usize, cx: &mut Context<Self>) -> Div {
        let d = &self.pages[index];
        let tasks = self.stream_tasks_for(index);
        let mut col = div().flex().flex_col().gap_3();

        if let Some(err) = &d.stream.task_error {
            col = col.child(
                div()
                    .p_2()
                    .rounded(px(8.))
                    .bg(rgb(hig::NEGATIVE))
                    .text_size(px(12.))
                    .text_color(rgb(hig::RED))
                    .child(err.clone()),
            );
        }

        if d.stream.tasks_loading && tasks.is_empty() {
            return col.child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(MUTED))
                    .child("Loading stream tasks…"),
            );
        }

        if d.stream.tasks_failed && tasks.is_empty() {
            return col.child(
                div()
                    .p_3()
                    .rounded(px(10.))
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(rgb(MUTED))
                            .child("Couldn’t load tasks for this stream."),
                    )
                    .child(
                        Button::new("stream-retry-tasks")
                            .debug_selector(|| "stream-retry-tasks".into())
                            .small()
                            .label("Retry")
                            .tooltip("Retry loading stream tasks")
                            .accessibility_label("Retry loading stream tasks")
                            .on_click(cx.listener(move |ws, _, w, cx| {
                                ws.refresh_stream_tasks(index, w, cx);
                            })),
                    ),
            );
        }

        if tasks.is_empty() {
            return col.child(
                div()
                    .p_3()
                    .rounded(px(10.))
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(rgb(MUTED))
                            .child("No active background tasks in this stream yet."),
                    )
                    .child(
                        Button::new("stream-open-ideas-from-empty")
                            .small()
                            .label("Browse task ideas")
                            .tooltip("View grounded task suggestions")
                            .accessibility_label("View grounded task suggestions")
                            .on_click(cx.listener(move |ws, _, _, cx| {
                                ws.pages[index].stream.drawer_tab = StreamDrawerTab::Ideas;
                                cx.notify();
                            })),
                    ),
            );
        }

        let writing = d.stream.writing_task.as_deref();
        for (k, task) in tasks.iter().enumerate() {
            let id = str_field(task, "id").to_owned();
            let title = {
                let t = str_field(task, "title");
                if t.is_empty() { "Background task" } else { t }.to_owned()
            };
            let status_text = task_status_label(task);
            let sleeping = task_is_sleeping(task);
            let needs = task_needs_attention(task);
            let summary = str_field(task, "last_summary").to_owned();
            let next_wake = task["next_wake_at"].as_str().and_then(format_local_time);
            let spend = task["spend_usd"].as_f64().unwrap_or(0.);
            let cap = task["max_spend_usd"].as_f64().unwrap_or(0.);
            let status_color = if needs {
                hig::ORANGE
            } else if sleeping {
                hig::SOFT
            } else {
                hig::GREEN
            };
            let busy_row = writing == Some(id.as_str());
            let run_id = id.clone();
            let toggle_id = id.clone();
            let card_sel = format!("stream-task-card-{id}");
            let run_sel = format!("stream-task-run-{id}");
            let toggle_sel = format!("stream-task-toggle-{id}");

            col = col.child(
                div()
                    .debug_selector(move || card_sel.clone())
                    .p_3()
                    .rounded(px(10.))
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(if needs { hig::ORANGE } else { BORDER }))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(TEXT))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .px(px(7.))
                                    .py(px(1.))
                                    .rounded_full()
                                    .bg(rgb(if needs {
                                        hig::CAUTION
                                    } else if sleeping {
                                        hig::RAISED
                                    } else {
                                        hig::POSITIVE
                                    }))
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(status_color))
                                    .child(status_text),
                            ),
                    )
                    .when(!summary.is_empty(), |v| {
                        v.child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(MUTED))
                                .child(summary),
                        )
                    })
                    .when_some(next_wake, |v, when| {
                        v.child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(hig::SOFT))
                                .child(format!("Next check: {when}")),
                        )
                    })
                    .when(cap > 0., |v| {
                        let frac = (spend / cap) as f32;
                        v.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(rgb(hig::SOFT))
                                        .child(format!("Budget ${spend:.2} / ${cap:.2}")),
                                )
                                .child(hig::meter(frac, hig::GREEN)),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap_2()
                            .pt_1()
                            .when(!sleeping && !needs, |v| {
                                v.child(
                                    Button::new(("stream-run-now", k))
                                        .debug_selector(move || run_sel.clone())
                                        .small()
                                        .label("Run now")
                                        .disabled(busy_row)
                                        .tooltip("Trigger an immediate check")
                                        .accessibility_label("Run background task now")
                                        .on_click(cx.listener(move |ws, _, w, cx| {
                                            ws.stream_task_action(
                                                index,
                                                run_id.clone(),
                                                "wake",
                                                Some(json!({"run_now": true})),
                                                w,
                                                cx,
                                            );
                                        })),
                                )
                            })
                            .when(!needs, |v| {
                                let label = if sleeping { "Wake" } else { "Sleep" };
                                let action = if sleeping { "wake" } else { "sleep" };
                                let body = sleeping.then(|| json!({"run_now": false}));
                                v.child(
                                    Button::new(("stream-sleep-wake", k))
                                        .debug_selector(move || toggle_sel.clone())
                                        .small()
                                        .ghost()
                                        .label(label)
                                        .disabled(busy_row)
                                        .tooltip(if sleeping {
                                            "Resume scheduled checks"
                                        } else {
                                            "Pause scheduled checks"
                                        })
                                        .accessibility_label(label)
                                        .on_click(cx.listener(move |ws, _, w, cx| {
                                            ws.stream_task_action(
                                                index,
                                                toggle_id.clone(),
                                                action,
                                                body.clone(),
                                                w,
                                                cx,
                                            );
                                        })),
                                )
                            })
                            .child(
                                Button::new(("stream-task-details", k))
                                    .small()
                                    .ghost()
                                    .label("Details")
                                    .tooltip("Open in Background Tasks view")
                                    .accessibility_label("Open task details")
                                    .on_click(cx.listener(|ws, _, w, cx| {
                                        ws.hub_open("/tasks", w, cx);
                                    })),
                            ),
                    ),
            );
        }
        col
    }

    fn stream_drawer_ideas(&self, index: usize, cx: &mut Context<Self>) -> Div {
        let d = &self.pages[index];
        let ideas = self.visible_stream_suggestions(index);
        let mut col = div().flex().flex_col().gap_3();

        col = col.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(hig::SOFT))
                        .child("Grounded in your connected sources"),
                )
                .child(
                    Button::new("drawer-refresh-ideas")
                        .small()
                        .ghost()
                        .label("Refresh")
                        .tooltip("Reload suggestions")
                        .accessibility_label("Reload suggestions")
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            ws.pages[index].stream.dismissed_suggestions.clear();
                            ws.refresh_stream_suggestions(index, w, cx);
                            cx.notify();
                        })),
                ),
        );

        if d.stream.suggestions_loading && ideas.is_empty() {
            return col.child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(MUTED))
                    .child("Loading suggestions…"),
            );
        }

        if d.stream.suggestions_failed && ideas.is_empty() {
            return col.child(
                div()
                    .p_3()
                    .rounded(px(10.))
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(rgb(MUTED))
                            .child("Couldn’t load suggestions."),
                    )
                    .child(
                        Button::new("drawer-retry-ideas")
                            .small()
                            .label("Retry")
                            .tooltip("Retry loading suggestions")
                            .accessibility_label("Retry loading suggestions")
                            .on_click(cx.listener(move |ws, _, w, cx| {
                                ws.refresh_stream_suggestions(index, w, cx);
                            })),
                    ),
            );
        }

        if ideas.is_empty() {
            return col.child(
                div()
                    .p_3()
                    .rounded(px(10.))
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .text_size(px(13.))
                    .text_color(rgb(MUTED))
                    .child("All suggestions are active or dismissed. Click Refresh to reload."),
            );
        }

        for (k, idea) in ideas.iter().enumerate() {
            col = col.child(self.suggestion_card(index, k, idea, true, cx));
        }
        col
    }

    fn stream_drawer_context(&self, index: usize) -> Div {
        let d = &self.pages[index];
        let rolled = d.extra["stream_session_rolled_at"]
            .as_str()
            .and_then(format_local_time);
        let sources: Vec<String> = d.stream.suggestions["connected_sources"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        let bookmarks: Vec<String> = d
            .meta
            .iter()
            .enumerate()
            .filter(|(_, m)| m["bookmarked"] == true)
            .filter_map(|(ix, _)| d.page.messages.get(ix))
            .map(|m| {
                let text = m.body.trim();
                let mut short: String = text.chars().take(120).collect();
                if text.chars().count() > 120 {
                    short.push('…');
                }
                short
            })
            .collect();

        let mut col = div().flex().flex_col().gap_3();

        col = col.child(
            div()
                .p_3()
                .rounded(px(10.))
                .bg(rgb(SURFACE))
                .border_1()
                .border_color(rgb(BORDER))
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT))
                        .child("Automatic context rollover"),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child("Streams start a fresh context window at midnight or after 4 hours idle. Recent turns, active tasks, and bookmarks carry forward while older history stays searchable."),
                )
                .when_some(rolled, |v, at| {
                    v.child(
                        div()
                            .pt_1()
                            .text_size(px(12.))
                            .text_color(rgb(hig::BLUE))
                            .child(format!("Last rollover: {at}")),
                    )
                }),
        );

        col = col.child(
            div()
                .p_3()
                .rounded(px(10.))
                .bg(rgb(SURFACE))
                .border_1()
                .border_color(rgb(BORDER))
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT))
                        .child("Pinned across rollovers"),
                )
                .when(bookmarks.is_empty(), |v| {
                    v.child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(hig::SOFT))
                            .child("Bookmark any reply in this stream to keep it pinned across context rollovers."),
                    )
                })
                .children(bookmarks.into_iter().map(|b| {
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child(format!("• {b}"))
                })),
        );

        if !sources.is_empty() {
            let mut chips = div().flex().items_center().flex_wrap().gap(px(6.));
            for src in sources {
                chips = chips.child(
                    div()
                        .px(px(7.))
                        .py(px(2.))
                        .rounded(px(6.))
                        .bg(rgb(hig::RAISED))
                        .border_1()
                        .border_color(rgb(hig::LINE))
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child(src),
                );
            }
            col = col.child(
                div()
                    .p_3()
                    .rounded(px(10.))
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .child("Connected sources"),
                    )
                    .child(chips),
            );
        }

        col
    }

    pub(super) fn stream_composer_mode(&self, index: usize, cx: &mut Context<Self>) -> Div {
        let task_mode = self.pages[index].stream.task_mode;
        div()
            .debug_selector(|| "stream-composer-mode".into())
            .flex()
            .items_center()
            .p(px(2.))
            .rounded(px(8.))
            .bg(rgb(hig::SUNKEN))
            .border_1()
            .border_color(rgb(hig::LINE))
            .gap(px(2.))
            .child(
                Button::new("stream-mode-chat")
                    .debug_selector(|| "stream-mode-chat".into())
                    .small()
                    .ghost()
                    .label("Chat")
                    .tooltip("Send a normal message in this stream")
                    .accessibility_label("Stream chat mode")
                    .when(!task_mode, |b| {
                        b.bg(rgb(hig::SELECTED))
                            .text_color(rgb(TEXT))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        ws.pages[index].stream.task_mode = false;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("stream-mode-task")
                    .debug_selector(|| "stream-mode-task".into())
                    .small()
                    .ghost()
                    .label("Start task")
                    .tooltip("Ask this persona to set up a background task")
                    .accessibility_label("Stream start task mode")
                    .when(task_mode, |b| {
                        b.bg(rgb(hig::SELECTED))
                            .text_color(rgb(hig::BLUE))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        ws.pages[index].stream.task_mode = true;
                        cx.notify();
                    })),
            )
    }

    pub(super) fn stream_task_mode_banner(&self, index: usize) -> Option<Div> {
        let d = &self.pages[index];
        if !d.is_stream() || !d.stream.task_mode {
            return None;
        }
        let speaker = d.speaker(self.account.demo);
        Some(
            div()
                .debug_selector(|| "stream-task-mode-banner".into())
                .pb_1()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(12.))
                .text_color(rgb(hig::BLUE))
                .child(hig::icon(Glyph::Sparkles, hig::BLUE, 13.))
                .child(format!(
                    "Task mode — describe what {speaker} should watch or run in the background."
                )),
        )
    }
}
