//! Compact summary for two-column Markdown status tables. Preserve the default
//! table renderer whenever there are links, formatting or unknown states.
use super::*;
use gpui_kit_assets::IconName as Glyph;
use style::{BLUE, GREEN, ORANGE, RED, VIOLET};

pub(super) struct Checks {
    title: String,
    rows: Vec<(String, String, u32)>,
}
fn status(value: &str) -> Option<u32> {
    Some(match value.to_lowercase().as_str() {
        "passed" | "done" | "complete" | "completed" | "success" => GREEN,
        "needs review" | "pending" | "warning" | "in progress" => ORANGE,
        "error" | "failed" | "blocked" => RED,
        _ => return None,
    })
}
fn cells(row: &Node) -> Option<(&str, &str)> {
    let [left, right] = row.children()?.as_slice() else {
        return None;
    };
    fn text(cell: &Node) -> Option<&str> {
        let [Node::Text(t)] = cell.children()?.as_slice() else {
            return None;
        };
        Some(t.value.trim())
    }
    Some((text(left)?, text(right)?))
}
pub(super) fn parse(node: &Node) -> Option<Checks> {
    let Node::Table(table) = node else {
        return None;
    };
    let (head, body) = table.children.split_first()?;
    if body.is_empty() || body.len() > 30 {
        return None;
    }
    let (title, right) = cells(head)?;
    if !matches!(right.to_lowercase().as_str(), "status" | "result") || title.is_empty() {
        return None;
    }
    let mut rows = vec![];
    for r in body {
        let (name, value) = cells(r)?;
        if name.is_empty() {
            return None;
        }
        rows.push((name.to_owned(), value.to_owned(), status(value)?));
    }
    Some(Checks {
        title: title.to_owned(),
        rows,
    })
}
fn icon(name: &str) -> (Glyph, u32) {
    let s = name.to_lowercase();
    if s.contains("chat") {
        (Glyph::MessageSquare, BLUE)
    } else if s.contains("knowledge") {
        (Glyph::BookOpen, VIOLET)
    } else if s.contains("search") {
        (Glyph::Search, ORANGE)
    } else {
        (Glyph::ListChecks, style::SOFT)
    }
}
pub(super) fn render(checks: &Checks, source: String) -> Div {
    let n = checks.rows.iter().filter(|r| r.2 == GREEN).count();
    let row = || {
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(15.))
            .py_2()
            .min_h(px(47.))
            .text_size(px(13.5))
    };
    let summary = format!("{n} of {} passed", checks.rows.len());
    div()
        .w_full()
        .min_w_0()
        .rounded(px(11.))
        .bg(rgb(crate::shell::SURFACE))
        .border_1()
        .border_color(rgb(crate::shell::BORDER))
        .group("checks")
        .child(
            row()
                .font_weight(FontWeight::SEMIBOLD)
                .child(style::icon(Glyph::ListChecks, MUTED, 16.))
                .child(div().flex_1().min_w_0().child(checks.title.clone()))
                .child(
                    div()
                        .invisible()
                        .group_hover("checks", |d| d.visible())
                        .child(copy("copy-table", "Copy Markdown table", source)),
                )
                .child(muted(summary)),
        )
        .children(checks.rows.iter().map(|(name, label, color)| {
            let (g, c) = icon(name);
            row()
                .border_t_1()
                .border_color(rgb(style::LINE))
                .child(style::icon(g, c, 16.))
                .child(div().min_w_0().flex_1().child(name.clone()))
                .child(style::badge(
                    label.clone(),
                    *color,
                    if *color == GREEN {
                        Glyph::CircleCheck
                    } else if *color == RED {
                        Glyph::CircleX
                    } else {
                        Glyph::CircleAlert
                    },
                ))
        }))
}

use controls::{card_heading, card_line, card_pill, card_row};
use gpui_component::checkbox::Checkbox;
use serde_json::json;
use std::collections::HashMap;
use vesper_client_knowledge::core::shell::capture_input;

pub(super) struct TaskList(Vec<Task>);

struct Task {
    text: String,
    checked: bool,
    marker: usize,
}

/// Only replace flat task lists with one paragraph per item. The Markdown
/// renderer retains mixed lists, nested lists and item continuation blocks.
pub(super) fn parse_tasks(node: &Node, source: &str) -> Option<TaskList> {
    let Node::List(list) = node else { return None };
    if list.children.is_empty()
        || !list.children.iter().all(|item| {
            matches!(item, Node::ListItem(item)
            if item.checked.is_some() && matches!(item.children.as_slice(), [Node::Paragraph(_)]))
        })
    {
        return None;
    }
    let tasks = task_rows(source)?;
    (tasks.len() == list.children.len()).then_some(TaskList(tasks))
}

fn task_rows(source: &str) -> Option<Vec<Task>> {
    let mut offset = 0;
    let mut tasks = Vec::new();
    for line in source.split_inclusive('\n') {
        let raw = line.trim_end_matches(['\r', '\n']);
        if !raw.trim().is_empty() {
            let task = cards::parse_rb_checklist_task_line(raw.to_owned())?;
            tasks.push(Task {
                text: task.text,
                checked: task.checked,
                marker: offset + raw.find('[')?,
            });
        }
        offset += line.len();
    }
    Some(tasks)
}

#[derive(Clone)]
enum Capture {
    Saving,
    Saved,
    Failed(&'static str),
}

pub(super) fn task_view(
    base: Div,
    tasks: &TaskList,
    source_start: usize,
    checklist: Option<Arc<replies::Checklist>>,
    reply: Option<&Reply>,
    w: &mut Window,
    cx: &mut App,
) -> Div {
    let key = reply.and_then(|r| r.message.as_deref()).unwrap_or_default();
    let receipts = w.use_keyed_state(
        SharedString::from(format!("captures-{key}-{source_start}")),
        cx,
        |_, _| HashMap::<usize, Capture>::new(),
    );
    let captured = receipts
        .read(cx)
        .values()
        .filter(|v| matches!(v, Capture::Saved))
        .count();
    let checked = tasks.0.iter().filter(|task| task.checked).count();
    let count = tasks.0.len();
    let can_capture = reply.is_some_and(|r| {
        r.message.is_some()
            && r.owner.upgrade().is_some_and(|owner| {
                let ws = owner.read(cx);
                ws.client.is_some() && r.current(ws).is_some_and(|d| !d.archived)
            })
    });
    base.child(
        card_row()
            .child(card_heading(
                "Checklist",
                format!("{checked} of {count} complete"),
            ))
            .when(can_capture, |row| {
                row.child(card_pill(format!("{captured} in inbox"), GREEN))
            }),
    )
    .child(style::meter(checked as f32 / count as f32, GREEN))
    .children(tasks.0.iter().enumerate().map(|(i, task)| {
        let offset = source_start + task.marker;
        let tick = Checkbox::new(("checklist-task", i))
            .checked(task.checked)
            .accessibility_label(task.text.clone())
            .disabled(checklist.is_none());
        let tick = if let Some(checklist) = checklist.clone() {
            tick.on_change(move |checked, w, cx| {
                cx.stop_propagation();
                checklist.toggle(offset, *checked, w, cx);
            })
        } else {
            tick
        };
        card_line()
            .gap(px(6.))
            .when(i + 1 == count, |row| row.border_b_0())
            .child(tick)
            .child(
                div()
                    .flex_1()
                    .min_w(px(100.))
                    .text_size(px(13.))
                    .when(task.checked, |d| d.line_through().text_color(rgb(MUTED)))
                    .child(markdown_view(
                        ("checklist-text", i),
                        task.text.clone(),
                        BASIC.clone(),
                    )),
            )
            .children(
                reply
                    .filter(|_| can_capture)
                    .and_then(|reply| capture_button(reply, task, i, &receipts, cx)),
            )
    }))
}

fn capture_button(
    reply: &Reply,
    task: &Task,
    i: usize,
    receipts: &Entity<HashMap<usize, Capture>>,
    cx: &App,
) -> Option<Button> {
    let mut input = capture_input(&task.text)?;
    // Preserve the full task Markdown even when its title fits on one line.
    input.body_md = Some(task.text.clone());
    let data = json!(input);
    let status = receipts.read(cx).get(&i);
    let (glyph, label, tooltip) = match status {
        Some(Capture::Saving) => (Glyph::Clock, "Capturing task", "Capturing task"),
        Some(Capture::Saved) => (Glyph::Check, "Captured in inbox", "Captured in inbox"),
        Some(Capture::Failed(err)) => (Glyph::RotateCcw, "Retry capture", *err),
        None => (
            Glyph::Bookmark,
            "Capture task",
            "Capture in Knowledge inbox",
        ),
    };
    let disabled = matches!(status, Some(Capture::Saving | Capture::Saved));
    let receipts = receipts.clone();
    let reply = reply.clone();
    Some(
        Button::new(("checklist-capture", i))
            .debug_selector(move || format!("capture-task-{i}"))
            .small()
            .outline()
            .icon(glyph)
            .accessibility_label(format!("{label} · {}", task.text))
            .tooltip(tooltip)
            .disabled(disabled)
            .on_click(move |_, w, cx| {
                cx.stop_propagation();
                let _ = reply.owner.update(cx, |ws, cx| {
                    if reply.current(ws).is_none_or(|d| d.archived)
                        || matches!(
                            receipts.read(cx).get(&i),
                            Some(Capture::Saved | Capture::Saving)
                        )
                    {
                        return;
                    }
                    receipts.update(cx, |status, cx| {
                        status.insert(i, Capture::Saving);
                        cx.notify();
                    });
                    let receipts = receipts.clone();
                    ws.request(
                        vesper_transport::Method::POST,
                        "/api/v1/knowledge/capture".into(),
                        Some(data.clone()),
                        w,
                        cx,
                        move |ws, result, w, cx| {
                            let status = match result {
                                Ok(capture) if capture["id"].is_string() => {
                                    ws.refresh_home(w, cx);
                                    Capture::Saved
                                }
                                Ok(_) => Capture::Failed("Missing inbox capture ID"),
                                Err(err) => Capture::Failed(err),
                            };
                            receipts.update(cx, |receipts, cx| {
                                receipts.insert(i, status);
                                cx.notify();
                            });
                        },
                    );
                });
            }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_rows_keep_the_same_byte_offsets_as_saved_markdown_toggles() {
        let source = "- [x] GPS 🧭\r\n\r\n- [ ] Ferry";
        let tasks = task_rows(source).unwrap();
        assert_eq!(tasks.len(), 2);
        assert!(tasks[0].checked);
        assert!(!tasks[1].checked);
        assert_eq!(tasks[1].marker, source.rfind('[').unwrap());
        assert_eq!(tasks[1].text, "Ferry");
        assert!(task_rows("- [ ] Item\n  continuation").is_none());
        assert!(task_rows("- [ ] Item\n- ordinary list item").is_none());
    }
}
