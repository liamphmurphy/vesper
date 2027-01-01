use super::*;
use crate::shell::viewer::workflow_artifacts::{
    ArtifactLightbox, LibraryCallback, LightboxLauncher, PreviewCallback, RunArtifact,
    RunArtifactKind, collect_run_artifacts, format_bytes, format_duration, image_dimensions,
};
use controls::{card_box, card_footer, card_heading, card_row};
use gpui_kit_assets::IconName as Glyph;
use serde_json::json;
use std::collections::HashMap;
use std::rc::Rc;
use vesper_client_markdown::{MdBlock, parse_markdown};
use vesper_transport::Method;

#[derive(Clone)]
struct Target {
    reply: Reply,
    chat: String,
    message: String,
    card: cards::RbWorkflowRunCard,
    epoch: u64,
}

impl Target {
    fn is_current(&self, ws: &Workspace) -> bool {
        ws.account.epoch == self.epoch
            && ws.client.is_some()
            && self
                .reply
                .current(ws)
                .is_some_and(|doc| doc.existing.as_deref() == Some(self.chat.as_str()))
    }
}

#[derive(Clone, Default)]
struct ViewState {
    definition: Option<Value>,
    run: Option<Value>,
    requests: usize,
    fetched: bool,
    runs_checked: bool,
    editing: bool,
    input_expanded: bool,
    starting: bool,
    poll_scheduled: bool,
    error: Option<&'static str>,
}

const INPUT_PREVIEW_MAX_LINES: usize = 5;
const INPUT_PREVIEW_MAX_CHARS: usize = 360;

#[derive(Debug, PartialEq, Eq)]
struct InputSummary {
    preview: String,
    truncated: bool,
    lines: usize,
    chars: usize,
}

fn summarize_input(input: &str) -> InputSummary {
    let trimmed = input.trim();
    let lines = if trimmed.is_empty() {
        0
    } else {
        trimmed.lines().count()
    };
    let chars = trimmed.chars().count();
    if lines <= INPUT_PREVIEW_MAX_LINES && chars <= INPUT_PREVIEW_MAX_CHARS {
        return InputSummary {
            preview: trimmed.to_owned(),
            truncated: false,
            lines,
            chars,
        };
    }
    let mut out = String::new();
    let mut kept_chars = 0usize;
    for line in trimmed.lines().take(INPUT_PREVIEW_MAX_LINES) {
        let sep = usize::from(!out.is_empty());
        let line_chars = line.chars().count();
        if kept_chars + sep + line_chars > INPUT_PREVIEW_MAX_CHARS {
            let budget = INPUT_PREVIEW_MAX_CHARS.saturating_sub(kept_chars + sep);
            if budget > 0 {
                if sep == 1 {
                    out.push('\n');
                }
                let slice: String = line.chars().take(budget).collect();
                let clean = slice
                    .rfind(char::is_whitespace)
                    .filter(|&idx| idx > budget / 2)
                    .map_or(slice.as_str(), |idx| &slice[..idx]);
                out.push_str(clean.trim_end());
                out.push('…');
            }
            break;
        }
        if sep == 1 {
            out.push('\n');
            kept_chars += 1;
        }
        out.push_str(line);
        kept_chars += line_chars;
    }
    if out.is_empty() {
        out = trimmed.chars().take(INPUT_PREVIEW_MAX_CHARS).collect();
        out.push('…');
    }
    InputSummary {
        preview: out,
        truncated: true,
        lines,
        chars,
    }
}

fn format_count(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn step_badge(node: &Value, state: Option<&str>) -> Option<(String, u32)> {
    match (node["type"].as_str(), state) {
        (Some("gate"), Some("waiting")) => return Some(("Needs approval".into(), hig::ORANGE)),
        (_, Some("running")) => return Some(("Running".into(), hig::BLUE)),
        (_, Some("waiting")) => return Some(("Waiting".into(), hig::ORANGE)),
        (_, Some("failed" | "error")) => return Some(("Failed".into(), hig::RED)),
        (_, Some("done")) => return Some(("Complete".into(), hig::GREEN)),
        (_, Some(other)) if !other.is_empty() => return Some((other.to_owned(), MUTED)),
        _ => {}
    }
    let cfg = &node["config"];
    match node["type"].as_str() {
        Some("gate") => {
            let max = cfg["max_attempts"].as_i64().filter(|&n| n > 0);
            let label = match max {
                Some(n) => format!("Approval gate · up to {n}×"),
                None => "Approval gate".into(),
            };
            Some((label, hig::ORANGE))
        }
        Some("agent") if cfg["images"] == true => Some(("Agent · Image".into(), hig::BLUE)),
        Some("agent" | "enrich") => Some(("Agent".into(), MUTED)),
        Some("branch") => Some(("Branch".into(), hig::VIOLET)),
        Some("action") => Some(("Action".into(), hig::BLUE)),
        Some("library") => Some(("Library".into(), hig::GREEN)),
        Some("chat") => Some(("Chat".into(), hig::GREEN)),
        Some("wiki") => Some(("Knowledge".into(), hig::GREEN)),
        _ => None,
    }
}

fn workflow_subtitle(
    nodes: &[&Value],
    definition: Option<&Value>,
    published: bool,
    workflow_id: &str,
) -> String {
    let version = definition
        .and_then(|d| d["published_version"].as_i64())
        .filter(|&v| v > 0);
    if nodes.is_empty() {
        return match version {
            Some(v) if published => format!("Published v{v}"),
            _ => workflow_id.to_owned(),
        };
    }
    let gates = nodes.iter().filter(|n| n["type"] == "gate").count();
    let mut parts = Vec::with_capacity(3);
    if let Some(v) = version {
        parts.push(format!("Published v{v}"));
    }
    parts.push(style::count(nodes.len() as i64, "step", "steps"));
    if gates > 0 {
        parts.push(style::count(
            gates as i64,
            "approval gate",
            "approval gates",
        ));
    }
    parts.join("  ·  ")
}

pub(in crate::shell::rich) fn workflow(
    base: Div,
    value: &cards::RbWorkflowRunCard,
    reply: Option<&Reply>,
    w: &mut Window,
    cx: &mut App,
) -> Div {
    let binding = reply.and_then(|reply| {
        let owner = reply.owner.upgrade()?;
        let ws = owner.read(cx);
        let doc = reply.current(ws)?;
        let chat = doc.existing.clone().filter(|id| path_id(id))?;
        let message = reply.message.clone().filter(|id| path_id(id))?;
        if ws.client.is_none() || !path_id(&value.workflow_id) {
            return None;
        }
        Some((
            Target {
                reply: reply.clone(),
                chat,
                message,
                card: value.clone(),
                epoch: ws.account.epoch,
            },
            doc.archived || doc.mutating,
        ))
    });
    let mut key = DefaultHasher::new();
    reply.hash(&mut key);
    value.workflow_id.hash(&mut key);
    value.input.hash(&mut key);
    binding
        .as_ref()
        .map(|(target, _)| target.epoch)
        .hash(&mut key);
    let key = key.finish() as usize;
    let state = w.use_keyed_state(("workflow-launch", key), cx, |_, _| ViewState::default());
    let snapshot = state.read(cx).clone();
    if let Some((target, _)) = &binding
        && !snapshot.fetched
    {
        let target = target.clone();
        let state = state.clone();
        w.defer(cx, move |w, cx| {
            if !state.read(cx).fetched {
                fetch(&target, &state, true, w, cx);
            }
        });
    }
    let run = snapshot
        .run
        .as_ref()
        .filter(|run| belongs_to_workflow(run, &value.workflow_id));
    let reply_used = snapshot.run.is_some() && run.is_none();
    let definition = snapshot.definition.as_ref();
    let published = definition.is_some_and(is_published);
    let graph = displayed_graph(run, definition);
    let nodes: Vec<_> = graph
        .and_then(|g| g["nodes"].as_array())
        .into_iter()
        .flatten()
        .filter(|n| n["type"] != "trigger")
        .collect();
    let name = run
        .and_then(|r| r["name"].as_str())
        .or_else(|| definition.and_then(|d| d["name"].as_str()))
        .unwrap_or("Workflow input");
    let mut subtitle = workflow_subtitle(&nodes, definition, published, &value.workflow_id);
    if let Some(r) = run
        && r["state"] == "done"
        && let (Some(created), Some(finished)) =
            (r["created_at"].as_str(), r["finished_at"].as_str())
        && let Some(dur) = format_duration(created, finished)
    {
        subtitle = format!("{subtitle}  ·  Completed in {dur}");
    }
    let (status, color) = match run.and_then(|r| r["state"].as_str()) {
        Some("running" | "waiting") if run.is_some_and(waiting_for_gate) => {
            ("Needs review", hig::ORANGE)
        }
        Some("waiting") => ("Waiting", hig::ORANGE),
        Some("running") => ("Running", hig::BLUE),
        Some("done") => ("Complete", hig::GREEN),
        Some("error" | "failed") => ("Failed", hig::RED),
        Some("stopped" | "cancelled") => ("Stopped", MUTED),
        Some(other) => (other, MUTED),
        None if snapshot.starting => ("Starting…", hig::BLUE),
        None if snapshot.editing => ("Editing input", hig::ORANGE),
        None if reply_used => ("Reply already used", MUTED),
        None if snapshot.requests != 0 => ("Loading…", MUTED),
        None if published && snapshot.runs_checked => ("Ready", hig::BLUE),
        None if definition.is_some() && !published => ("Unpublished", hig::ORANGE),
        None => ("Workflow details", MUTED),
    };
    let status_pill = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded_full()
        .bg(rgb(color).opacity(0.14))
        .text_color(rgb(color))
        .font_weight(FontWeight::MEDIUM)
        .text_size(px(12.))
        .px(px(10.))
        .py(px(3.))
        .child(div().size(px(6.)).rounded_full().bg(rgb(color)))
        .child(status.to_owned());

    let artifacts = run.map(collect_run_artifacts).unwrap_or_default();
    let mut cached_images: HashMap<String, Arc<Image>> = HashMap::new();
    let mut image_states: HashMap<String, Result<Option<Arc<Image>>, &'static str>> =
        HashMap::new();
    let client = binding
        .as_ref()
        .and_then(|(t, _)| t.reply.owner.upgrade())
        .and_then(|owner| owner.read(cx).client.clone());
    if let Some((target, _)) = &binding
        && let Some(owner) = target.reply.owner.upgrade()
    {
        let ws = owner.read(cx);
        for art in &artifacts {
            if let Some(path) = art.preview_path() {
                let res = ws.media.picture(path);
                if let Ok(Some(im)) = &res {
                    cached_images.insert(path.to_owned(), im.clone());
                }
                image_states.insert(path.to_owned(), res);
            }
        }
    }

    let editor = w.use_keyed_state(("workflow-confirm-input", key), cx, |w, cx| {
        TextareaState::new(w, cx)
            .rows(5)
            .default_value(value.input.clone())
    });
    let current_input = run
        .and_then(|r| r["input"].as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| editor.read(cx).value().to_string());
    let summary = summarize_input(&current_input);
    let can_edit = binding
        .as_ref()
        .is_some_and(|(_, blocked)| !blocked && can_start(&snapshot))
        && run.is_none();
    let run_completed_with_artifacts =
        run.is_some_and(|r| r["state"] == "done") && !artifacts.is_empty();
    let run_id_for_link = run
        .and_then(|r| r["id"].as_str())
        .filter(|id| path_id(id))
        .map(str::to_owned);
    let run_error = run
        .and_then(|v| v["error"].as_str().filter(|v| !v.is_empty()))
        .map(str::to_owned)
        .or_else(|| snapshot.error.map(str::to_owned));
    let waiting_gate = run.is_some_and(waiting_for_gate);
    let node_rows: Vec<_> = nodes
        .iter()
        .map(|node| {
            let step = run.and_then(|r| latest_step(r, node));
            let st = step.and_then(|s| s["state"].as_str()).map(str::to_owned);
            let is_gate = node["type"] == "gate";
            let badge = step_badge(node, st.as_deref());
            let title = node["title"]
                .as_str()
                .filter(|v| !v.is_empty())
                .or_else(|| node["id"].as_str())
                .unwrap_or_default()
                .to_owned();
            let node_id = node["id"].as_str().unwrap_or("");
            let img_count = artifacts
                .iter()
                .filter(|a| a.is_image() && a.node_id == node_id)
                .count();
            let attempt = step.and_then(|s| s["attempt"].as_i64()).unwrap_or(1);
            let output_pill = if img_count > 0 {
                let imgs = style::count(img_count as i64, "image", "images");
                Some(if attempt > 1 {
                    format!("{imgs} · {attempt}×")
                } else {
                    imgs
                })
            } else {
                None
            };
            (title, st, is_gate, badge, output_pill)
        })
        .collect();
    let has_run = run.is_some();
    let input_is_valid = validated_input(editor.read(cx).value().as_ref()).is_some();
    let initial_input = value.input.clone();
    let name_owned = name.to_owned();

    let on_open_library: Option<LibraryCallback> = binding.as_ref().map(|(target, _)| {
        let reply = target.reply.clone();
        let epoch = target.epoch;
        Rc::new(move |w: &mut Window, cx: &mut App| {
            let _ = reply.owner.update(cx, |ws, cx| {
                if reply.current(ws).is_some() && ws.account.epoch == epoch {
                    ws.hub_open("/library", w, cx);
                }
            });
        }) as LibraryCallback
    });

    let on_request_preview: Option<PreviewCallback> = binding.as_ref().map(|(target, _)| {
        let target = target.clone();
        Rc::new(move |path: String, w: &mut Window, cx: &mut App| {
            let _ = target.reply.owner.update(cx, |ws, cx| {
                if target.is_current(ws) && matches!(ws.media.picture(&path), Ok(None)) {
                    ws.load_preview(path, w, cx);
                }
            });
        }) as PreviewCallback
    });

    let lb_artifacts = artifacts.clone();
    let lb_cached = cached_images.clone();
    let lb_open_lib = on_open_library.clone();
    let lb_name = name_owned.clone();

    let build_card = move |launch: Option<LightboxLauncher>| -> Div {
        // Reserve breathing room on the right so the card's floating overflow menu
        // never collides with the status pill.
        let mut card = base.gap(px(12.)).p(px(16.)).child(
            card_row()
                .pr(px(34.))
                .gap(px(12.))
                .pb(px(12.))
                .border_b_1()
                .border_color(rgb(hig::LINE))
                .child(style::tile(Glyph::Workflow, hig::BLUE, 36.))
                .child(card_heading(name_owned.clone(), subtitle))
                .child(status_pill),
        );

        // Clickable Artifacts section (hero uncropped preview + secondary artifact chips).
        if !artifacts.is_empty() {
            card = card.child(render_artifacts_section(
                &artifacts,
                &cached_images,
                &image_states,
                binding.as_ref().map(|(t, _)| t),
                run_id_for_link.as_deref(),
                launch.as_ref(),
                on_open_library.clone(),
            ));
        }

        // Input section: compact one-line disclosure for completed runs with artifacts,
        // full wrapped preview/editor otherwise.
        if run_completed_with_artifacts
            && !snapshot.input_expanded
            && !current_input.trim().is_empty()
        {
            let toggle_state = state.clone();
            let first_line = current_input
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("");
            let line_hint = style::count(summary.lines.max(1) as i64, "line", "lines");
            card = card.child(
                div()
                    .debug_selector(|| "workflow-input-collapsed".into())
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(rgb(hig::SUNKEN))
                    .border_1()
                    .border_color(rgb(hig::LINE))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(MUTED))
                            .child("INPUT"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(rgb(MUTED))
                            .child(first_line.to_owned()),
                    )
                    .child(
                        Button::new("workflow-toggle-input")
                            .debug_selector(|| "workflow-toggle-input".into())
                            .ghost()
                            .small()
                            .icon(Glyph::ChevronDown)
                            .label(format!("Show ({line_hint})"))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                toggle_state.update(cx, |s, cx| {
                                    s.input_expanded = true;
                                    cx.notify();
                                });
                            }),
                    ),
            );
        } else {
            let input_header = div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(MUTED))
                        .child("WORKFLOW INPUT"),
                )
                .when(can_edit && !snapshot.editing, |row| {
                    let edit_state = state.clone();
                    row.child(
                        Button::new("workflow-edit-inline")
                            .ghost()
                            .small()
                            .icon(Glyph::Pencil)
                            .label("Edit input")
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                edit_state.update(cx, |s, cx| {
                                    if can_start(s) {
                                        s.editing = true;
                                        cx.notify();
                                    }
                                });
                            }),
                    )
                });
            let input_body = if snapshot.editing && !has_run {
                card_box().w_full().child(
                    Textarea::new(&editor)
                        .aria_label("Workflow input")
                        .readonly(snapshot.starting),
                )
            } else {
                let expanded = snapshot.input_expanded;
                let toggle_state = state.clone();
                let show_toggle = summary.truncated || run_completed_with_artifacts;
                let display_text = if expanded || !summary.truncated {
                    current_input.clone()
                } else {
                    summary.preview.clone()
                };
                let content = div()
                    .id(("workflow-input-scroll", key))
                    .w_full()
                    .min_w_0()
                    .px(px(12.))
                    .py(px(10.))
                    .when(expanded && summary.truncated, |d| {
                        d.max_h(px(280.)).overflow_y_scroll()
                    })
                    .child(div().w_full().min_w_0().child(nested(display_text)));
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .bg(rgb(hig::SUNKEN))
                    .overflow_hidden()
                    .debug_selector(|| "workflow-input-preview".into())
                    .child(content)
                    .when(show_toggle, |box_div| {
                        let toggle_label = if expanded {
                            "Collapse input".to_owned()
                        } else {
                            format!(
                                "Show full input ({} · {} chars)",
                                style::count(summary.lines as i64, "line", "lines"),
                                format_count(summary.chars),
                            )
                        };
                        box_div.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .border_t_1()
                                .border_color(rgb(hig::LINE))
                                .bg(rgb(SURFACE))
                                .px(px(8.))
                                .py(px(4.))
                                .child(
                                    Button::new("workflow-toggle-input")
                                        .debug_selector(|| "workflow-toggle-input".into())
                                        .ghost()
                                        .small()
                                        .w_full()
                                        .justify_between()
                                        .icon(if expanded {
                                            Glyph::ChevronUp
                                        } else {
                                            Glyph::ChevronDown
                                        })
                                        .label(toggle_label)
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            toggle_state.update(cx, |s, cx| {
                                                s.input_expanded = !s.input_expanded;
                                                cx.notify();
                                            });
                                        }),
                                ),
                        )
                    })
            };
            card = card.child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(input_header)
                    .child(input_body),
            );
        }

        if !node_rows.is_empty() {
            let mut steps_list = div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(MUTED))
                                .child("PIPELINE STEPS"),
                        )
                        .child(muted(style::count(node_rows.len() as i64, "step", "steps"))),
                );
            let total = node_rows.len();
            for (i, (step_title, step_state, is_gate, badge, output_pill)) in
                node_rows.into_iter().enumerate()
            {
                let state_str = step_state.as_deref();
                let circle = div()
                    .size(px(22.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(if state_str == Some("done") {
                        hig::GREEN
                    } else if is_gate {
                        hig::ORANGE
                    } else if state_str == Some("running") {
                        hig::BLUE
                    } else {
                        BORDER
                    }))
                    .bg(if state_str == Some("done") {
                        rgb(hig::GREEN).opacity(0.18)
                    } else if is_gate {
                        rgb(hig::ORANGE).opacity(0.14)
                    } else if state_str == Some("running") {
                        rgb(hig::BLUE).opacity(0.16)
                    } else {
                        rgb(hig::RAISED)
                    })
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(if is_gate && state_str != Some("done") {
                        hig::ORANGE
                    } else {
                        TEXT
                    }))
                    .when(state_str == Some("done"), |tick| {
                        tick.child(style::icon(Glyph::Check, hig::GREEN, 13.))
                    })
                    .when(state_str != Some("done"), |tick| {
                        tick.child((i + 1).to_string())
                    });
                steps_list = steps_list.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(px(10.))
                        .py(px(6.))
                        .when(i + 1 < total, |r| {
                            r.border_b_1().border_color(rgb(hig::LINE))
                        })
                        .child(circle)
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(120.))
                                .text_size(px(13.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(TEXT))
                                .child(step_title),
                        )
                        .children(output_pill.map(|text| {
                            div()
                                .flex_none()
                                .rounded(px(6.))
                                .bg(rgb(hig::BLUE).opacity(0.14))
                                .text_color(rgb(hig::BLUE))
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(px(12.))
                                .px(px(8.))
                                .py(px(2.))
                                .child(text)
                        }))
                        .children(badge.map(|(text, color)| {
                            div()
                                .flex_none()
                                .rounded(px(6.))
                                .bg(rgb(color).opacity(0.14))
                                .text_color(rgb(color))
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(px(12.))
                                .px(px(8.))
                                .py(px(2.))
                                .child(text)
                        })),
                );
            }
            card = card.child(steps_list);
        }
        if let Some(error) = run_error {
            card = card.child(muted(error).text_color(rgb(hig::RED)));
        }
        if let Some((target, blocked)) = binding {
            let primary = if let Some(id) = run_id_for_link.clone() {
                let path = format!("/workflow-runs/{id}");
                let reply = target.reply.clone();
                let epoch = target.epoch;
                Button::new("workflow-open")
                    .debug_selector(|| "workflow-open".into())
                    .primary()
                    .small()
                    .label(if waiting_gate {
                        "Review approval"
                    } else {
                        "Open run"
                    })
                    .on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        let _ = reply.owner.update(cx, |ws, cx| {
                            if reply.current(ws).is_some() && ws.account.epoch == epoch {
                                ws.hub_open(&path, w, cx);
                            }
                        });
                    })
            } else {
                let disabled = blocked || !can_start(&snapshot) || !input_is_valid;
                let state = state.clone();
                let target = target.clone();
                let editor = editor.clone();
                Button::new("workflow-start")
                    .debug_selector(|| "workflow-start".into())
                    .primary()
                    .small()
                    .icon(Glyph::Play)
                    .label("Start run")
                    .disabled(disabled)
                    .on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        start(&target, &state, &editor, w, cx);
                    })
            };
            let refreshing = snapshot.requests != 0 || snapshot.starting;
            let editing = snapshot.editing;
            let cancel_state = state.clone();
            let edit_state = state.clone();
            let fetch_state = state.clone();
            let open_reply = target.reply.clone();
            let open_epoch = target.epoch;
            let workflow_path = format!("/workflows/{}", target.card.workflow_id);
            let refresh_target = target.clone();
            card = card.child(
                card_footer()
                    .child(primary)
                    .when_some(launch.filter(|_| !artifacts.is_empty()), |row, l| {
                        row.child(
                            Button::new("workflow-view-artifacts")
                                .debug_selector(|| "workflow-view-artifacts".into())
                                .small()
                                .outline()
                                .icon(Glyph::Images)
                                .label("View artifacts")
                                .on_click(l.open(0, false)),
                        )
                    })
                    .when(!has_run && editing, |row| {
                        row.child(
                            Button::new("workflow-cancel")
                                .debug_selector(|| "workflow-cancel".into())
                                .small()
                                .outline()
                                .label("Cancel")
                                .disabled(refreshing)
                                .on_click(move |_, w, cx| {
                                    cx.stop_propagation();
                                    let view = cancel_state.read(cx);
                                    if view.starting || view.requests != 0 {
                                        return;
                                    }
                                    editor.update(cx, |field, cx| {
                                        field.set_value(initial_input.clone(), w, cx);
                                    });
                                    cancel_state.update(cx, |s, cx| {
                                        s.editing = false;
                                        s.error = None;
                                        cx.notify();
                                    });
                                }),
                        )
                    })
                    .when(!has_run && !editing, |row| {
                        row.child(
                            Button::new("workflow-edit")
                                .debug_selector(|| "workflow-edit".into())
                                .small()
                                .outline()
                                .label("Edit input")
                                .disabled(blocked || !can_start(&snapshot))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    edit_state.update(cx, |s, cx| {
                                        if can_start(s) {
                                            s.editing = true;
                                            cx.notify();
                                        }
                                    });
                                }),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("workflow-open-definition")
                            .debug_selector(|| "workflow-open-definition".into())
                            .small()
                            .ghost()
                            .icon(Glyph::ArrowUpRight)
                            .label("Open workflow")
                            .on_click(move |_, w, cx| {
                                cx.stop_propagation();
                                let _ = open_reply.owner.update(cx, |ws, cx| {
                                    if open_reply.current(ws).is_some()
                                        && ws.account.epoch == open_epoch
                                    {
                                        ws.hub_open(&workflow_path, w, cx);
                                    }
                                });
                            }),
                    )
                    .child(
                        Button::new("workflow-refresh")
                            .small()
                            .outline()
                            .icon(Glyph::RotateCcw)
                            .accessibility_label("Refresh workflow")
                            .tooltip("Refresh workflow")
                            .disabled(refreshing)
                            .on_click(move |_, w, cx| {
                                cx.stop_propagation();
                                fetch(&refresh_target, &fetch_state, true, w, cx);
                            }),
                    ),
            );
        }
        card
    };

    if lb_artifacts.is_empty() {
        build_card(None)
    } else {
        div().w_full().min_w_0().child(
            div()
                .id(("workflow-card-lightbox", key))
                .w_full()
                .min_w_0()
                .child(ArtifactLightbox {
                    run_name: lb_name,
                    artifacts: lb_artifacts,
                    client,
                    cached_images: lb_cached,
                    on_request_preview,
                    on_open_library: lb_open_lib,
                    body: Box::new(move |launch| build_card(Some(launch))),
                }),
        )
    }
}

fn render_artifacts_section(
    artifacts: &[RunArtifact],
    cached_images: &HashMap<String, Arc<Image>>,
    image_states: &HashMap<String, Result<Option<Arc<Image>>, &'static str>>,
    target: Option<&Target>,
    run_id: Option<&str>,
    launch: Option<&LightboxLauncher>,
    on_open_library: Option<LibraryCallback>,
) -> Div {
    let mut section = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(8.))
        .debug_selector(|| "workflow-artifacts-section".into());

    // Section header: "ARTIFACTS · N" + "View all in run ↗".
    let mut hdr = div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(MUTED))
                .child(format!("ARTIFACTS · {}", artifacts.len())),
        );
    if let (Some(id), Some(target)) = (run_id, target) {
        let path = format!("/workflow-runs/{id}");
        let reply = target.reply.clone();
        let epoch = target.epoch;
        hdr = hdr.child(
            Button::new("workflow-view-all-in-run")
                .ghost()
                .small()
                .icon(Glyph::ArrowUpRight)
                .label("View all in run")
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    let _ = reply.owner.update(cx, |ws, cx| {
                        if reply.current(ws).is_some() && ws.account.epoch == epoch {
                            ws.hub_open(&path, w, cx);
                        }
                    });
                }),
        );
    }
    section = section.child(hdr);

    // Hero clickable image stage when the primary artifact is an image.
    let mut secondary_start = 0usize;
    if let Some(hero) = artifacts.first()
        && hero.is_image()
    {
        secondary_start = 1;
        let path = hero.preview_path().unwrap_or("");
        let cached = cached_images.get(path).cloned();
        let state = image_states.get(path);
        let (badge_text, badge_color) = hero.attempt_badge();

        let dims_label = cached
            .as_ref()
            .and_then(|im| image_dimensions(im))
            .map(|(w, h)| format!("{w} × {h} {}", hero.format_short()))
            .unwrap_or_else(|| hero.format_short().to_owned());
        let mut meta_parts = vec![hero.step_title.clone(), dims_label];
        if hero.size_bytes > 0 {
            meta_parts.push(format_bytes(hero.size_bytes));
        }

        let mut stage = div()
            .id("workflow-artifact-hero")
            .debug_selector(|| "workflow-artifact-hero".into())
            .w_full()
            .min_w_0()
            .h(px(274.))
            .rounded(px(10.))
            .bg(rgb(hig::SUNKEN))
            .border_1()
            .border_color(rgb(BORDER))
            .overflow_hidden()
            .relative()
            .flex()
            .flex_col()
            .when_some(launch, |d, l| d.cursor_pointer().on_click(l.open(0, false)));

        // Image display area (aspect-preserved, never cropped).
        let preview_area = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .px(px(16.))
            .pt(px(12.))
            .pb(px(8.))
            .flex()
            .items_center()
            .justify_center()
            .map(|area| {
                if let Some(im) = cached {
                    area.child(
                        img(im)
                            .debug_selector(|| "workflow-artifact-hero-img".into())
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    )
                } else if matches!(state, Some(Err("Loading image…")) | Some(Ok(None)) | None) {
                    area.child(muted("Loading image…".into()))
                } else if let Some(target) = target {
                    let target = target.clone();
                    let retry_path = path.to_owned();
                    area.child(
                        Button::new("workflow-hero-retry")
                            .small()
                            .outline()
                            .label("Retry image")
                            .on_click(move |_, w, cx| {
                                cx.stop_propagation();
                                let _ = target.reply.owner.update(cx, |ws, cx| {
                                    if target.is_current(ws) {
                                        ws.load_preview(retry_path.clone(), w, cx);
                                    }
                                });
                            }),
                    )
                } else {
                    area.child(muted("Preview unavailable".into()))
                }
            });

        // Bottom caption & quick actions bar.
        let caption_bar = div()
            .w_full()
            .min_w_0()
            .flex_none()
            .px(px(12.))
            .py(px(8.))
            .bg(rgb(hig::CHROME))
            .border_t_1()
            .border_color(rgb(hig::LINE))
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(140.))
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(TEXT))
                            .child(hero.filename.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(rgb(MUTED))
                            .child(meta_parts.join("  ·  ")),
                    ),
            )
            .when_some(launch, |row, l| {
                row.child(
                    Button::new("workflow-artifact-fullscreen")
                        .debug_selector(|| "workflow-artifact-fullscreen".into())
                        .small()
                        .outline()
                        .icon(Glyph::Maximize)
                        .label("Fullscreen")
                        .on_click(l.open(0, false)),
                )
            })
            .when_some(
                hero.saved_to_library.then_some(on_open_library).flatten(),
                |row, open_lib| {
                    row.child(
                        Button::new("workflow-artifact-library")
                            .small()
                            .outline()
                            .icon(Glyph::ArrowUpRight)
                            .label("In Library")
                            .on_click(move |_, w, cx| {
                                cx.stop_propagation();
                                open_lib(w, cx);
                            }),
                    )
                },
            );

        stage = stage
            .child(preview_area)
            .child(caption_bar)
            // Top-left provenance badge.
            .child(
                div()
                    .absolute()
                    .top(px(10.))
                    .left(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .bg(rgb(hig::CHROME))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .child(div().size(px(6.)).rounded_full().bg(rgb(badge_color)))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(TEXT))
                            .child(badge_text),
                    ),
            )
            // Top-right click-to-inspect cue.
            .child(
                div()
                    .absolute()
                    .top(px(10.))
                    .right(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .bg(rgb(hig::CHROME))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .child(style::icon(Glyph::Maximize, TEXT, 12.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(TEXT))
                            .child("Click to inspect"),
                    ),
            );

        section = section.child(stage);
    }

    // Secondary artifact chips (blueprints, superseded attempts, additional images).
    if secondary_start < artifacts.len() {
        let mut chips = div().w_full().min_w_0().flex().flex_wrap().gap(px(8.));
        for (offset, art) in artifacts[secondary_start..].iter().take(4).enumerate() {
            let idx = secondary_start + offset;
            let (tag_label, tag_color, title, sub, open_compare) = match &art.kind {
                RunArtifactKind::Document { .. } => (
                    "MD".to_owned(),
                    hig::BLUE,
                    art.step_title.clone(),
                    format!("Step {} · {}", art.step_index, format_bytes(art.size_bytes)),
                    false,
                ),
                RunArtifactKind::Image { .. } if art.superseded => (
                    format!("v{}", art.attempt),
                    hig::ORANGE,
                    format!("Attempt {} (Superseded)", art.attempt),
                    format!("Compare with Attempt {} in lightbox", art.max_attempt),
                    true,
                ),
                RunArtifactKind::Image { .. } => (
                    art.format_short().to_owned(),
                    hig::BLUE,
                    art.filename.clone(),
                    art.step_title.clone(),
                    false,
                ),
            };
            chips = chips.child(
                div()
                    .id(("workflow-artifact-chip", idx))
                    .debug_selector(move || format!("workflow-artifact-chip-{idx}"))
                    .flex_1()
                    .min_w(px(210.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .p(px(8.))
                    .rounded(px(8.))
                    .bg(rgb(hig::SUNKEN))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .when_some(launch, |d, l| {
                        d.cursor_pointer().on_click(l.open(idx, open_compare))
                    })
                    .child(
                        div()
                            .size(px(28.))
                            .flex_none()
                            .rounded(px(6.))
                            .bg(rgb(tag_color).opacity(0.15))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(tag_color))
                            .child(tag_label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(TEXT))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(rgb(MUTED))
                                    .child(sub),
                            ),
                    )
                    .child(style::icon(Glyph::ChevronRight, MUTED, 14.)),
            );
        }
        section = section.child(chips);
    }

    section
}

fn path_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn latest_step<'a>(run: &'a Value, node: &Value) -> Option<&'a Value> {
    run["steps"]
        .as_array()?
        .iter()
        .filter(|step| step["node_id"] == node["id"])
        .max_by_key(|step| step["attempt"].as_i64().unwrap_or(0))
}

fn waiting_for_gate(run: &Value) -> bool {
    matches!(run["state"].as_str(), Some("running" | "waiting"))
        && run["graph"]["nodes"].as_array().is_some_and(|nodes| {
            nodes.iter().any(|n| {
                n["type"] == "gate" && latest_step(run, n).is_some_and(|s| s["state"] == "waiting")
            })
        })
}

fn is_published(definition: &Value) -> bool {
    definition["published_version"]
        .as_i64()
        .is_some_and(|version| version > 0)
}

fn displayed_graph<'a>(run: Option<&'a Value>, definition: Option<&'a Value>) -> Option<&'a Value> {
    if let Some(run) = run {
        return run.get("graph");
    }
    let definition = definition?;
    // The definition exposes only its draft. Show it when the server confirms
    // it matches the published graph used to start runs.
    if is_published(definition) && definition["unpublished_changes"] == false {
        return definition.get("draft");
    }
    None
}

fn can_start(view: &ViewState) -> bool {
    view.runs_checked
        && view.run.is_none()
        && !view.starting
        && view.requests == 0
        && view.definition.as_ref().is_some_and(is_published)
}

fn validated_input(input: &str) -> Option<&str> {
    let input = input.trim();
    (!input.is_empty() && input.chars().count() <= 20_000).then_some(input)
}

fn proposes_workflow(body: &str, expected: &cards::RbWorkflowRunCard) -> bool {
    parse_markdown(body.to_owned(), true, vec![])
        .blocks
        .into_iter()
        .any(|block| match block {
            MdBlock::Code { info, code }
                if info.split_whitespace().next() == Some("workflow-run") =>
            {
                // The server requires the canonical workflow UUID in the reply.
                body.contains(&expected.workflow_id)
                    && cards::parse_rb_workflow_run(code).as_ref() == Some(expected)
            }
            _ => false,
        })
}

fn belongs_to_workflow(run: &Value, workflow: &str) -> bool {
    // A deleted definition clears workflow_id; the run still belongs to its reply.
    run["workflow_id"].is_null() || run["workflow_id"] == workflow
}

fn run_id_in_reply<'a>(run: &'a Value, chat: &str, message: &str) -> Option<&'a str> {
    let id = run["id"].as_str().filter(|id| path_id(id))?;
    (run["chat_id"] == chat && run["message_id"] == message).then_some(id)
}

fn linked_run(results: &Value, chat: &str, message: &str) -> Option<Value> {
    results["runs"]
        .as_array()?
        .iter()
        .find(|run| run_id_in_reply(run, chat, message).is_some())
        .cloned()
}

fn fetch(
    target: &Target,
    state: &Entity<ViewState>,
    include_definition: bool,
    w: &mut Window,
    cx: &mut App,
) {
    let _ = target.reply.owner.update(cx, |ws, cx| {
        if !target.is_current(ws) || state.read(cx).requests != 0 || state.read(cx).starting {
            return;
        }
        let known_run = state
            .read(cx)
            .run
            .as_ref()
            .and_then(|run| run_id_in_reply(run, &target.chat, &target.message))
            .map(str::to_owned);
        let include_definition = include_definition && known_run.is_none();
        let run_path = match known_run.as_deref() {
            Some(id) => format!("/api/v1/workflow-runs/{id}"),
            None => format!("/api/v1/chats/{}/workflows", target.chat),
        };
        state.update(cx, |s, cx| {
            s.fetched = true;
            if include_definition {
                s.error = None;
            }
            s.requests = 1 + usize::from(include_definition);
            cx.notify();
        });
        let state_for_runs = state.clone();
        let target_for_runs = target.clone();
        ws.request(
            Method::GET,
            run_path,
            None,
            w,
            cx,
            move |_, result, w, cx| {
                let state = &state_for_runs;
                let target = &target_for_runs;
                state.update(cx, |s, cx| {
                    s.requests -= 1;
                    match result {
                        Ok(result)
                            if known_run.as_deref().is_some_and(|id| {
                                run_id_in_reply(&result, &target.chat, &target.message) == Some(id)
                            }) =>
                        {
                            s.run = Some(result);
                            s.error = None;
                        }
                        Ok(result) if known_run.is_none() && result["runs"].is_array() => {
                            s.runs_checked = true;
                            s.run = linked_run(&result, &target.chat, &target.message);
                            if s.run.is_some() {
                                s.editing = false;
                                s.error = None;
                            }
                        }
                        Ok(_) => {
                            s.runs_checked = false;
                            s.error = Some("Unexpected workflow response.");
                        }
                        Err(error) => {
                            s.runs_checked = false;
                            s.error = Some(error);
                        }
                    }
                    cx.notify();
                });
                poll(target, state, w, cx);
            },
        );
        if include_definition {
            let state = state.clone();
            ws.request(
                Method::GET,
                format!("/api/v1/workflows/{}", target.card.workflow_id),
                None,
                w,
                cx,
                move |_, result, _, cx| {
                    state.update(cx, |s, cx| {
                        s.requests -= 1;
                        s.definition = match result {
                            Ok(definition) => Some(definition),
                            Err(error) => {
                                if s.run.is_none() {
                                    s.error.get_or_insert(error);
                                }
                                None
                            }
                        };
                        cx.notify();
                    });
                },
            );
        }
    });
}

fn poll(target: &Target, state: &Entity<ViewState>, w: &mut Window, cx: &mut Context<Workspace>) {
    let current = state.read(cx);
    if current.poll_scheduled
        || !current.run.as_ref().is_some_and(|run| {
            belongs_to_workflow(run, &target.card.workflow_id)
                && matches!(run["state"].as_str(), Some("running" | "waiting"))
        })
    {
        return;
    }
    state.update(cx, |s, _| s.poll_scheduled = true);
    let target = target.clone();
    let state = state.downgrade();
    cx.spawn_in(w, async move |_, cx| {
        cx.background_executor()
            .timer(std::time::Duration::from_secs(3))
            .await;
        // Schedule the next read only while the source card still exists.
        let _ = cx.update(|w, cx| {
            let Some(state) = state.upgrade() else { return };
            state.update(cx, |s, _| s.poll_scheduled = false);
            fetch(&target, &state, false, w, cx);
        });
    })
    .detach();
}

fn start(
    target: &Target,
    state: &Entity<ViewState>,
    editor: &Entity<TextareaState>,
    w: &mut Window,
    cx: &mut App,
) {
    let _ = target.reply.owner.update(cx, |ws, cx| {
        let view = state.read(cx);
        if !can_start(view) || !target.is_current(ws) {
            return;
        }
        if target.reply.current(ws).is_none_or(|doc| {
            doc.archived
                || doc.mutating
                || !doc.items.iter().any(|item| {
                    item.id == target.message
                        && item.role == "assistant"
                        && proposes_workflow(&item.body_md, &target.card)
                })
        }) {
            state.update(cx, |s, cx| {
                s.error = Some("The workflow proposal changed or is no longer available.");
                cx.notify();
            });
            return;
        }
        let Some(body) = start_body(&target.card.workflow_id, &target.message, editor, cx) else {
            return;
        };
        state.update(cx, |s, cx| {
            s.starting = true;
            s.error = None;
            cx.notify();
        });
        let state = state.clone();
        let target = target.clone();
        ws.request(
            Method::POST,
            format!("/api/v1/chats/{}/workflows", target.chat),
            Some(body),
            w,
            cx,
            move |ws, result, w, cx| {
                let result = result.and_then(|run| {
                    if run_id_in_reply(&run, &target.chat, &target.message).is_some()
                        && run["workflow_id"] == target.card.workflow_id
                    {
                        Ok(run)
                    } else {
                        Err("Unexpected workflow start response.")
                    }
                });
                let started = result.is_ok();
                state.update(cx, |s, cx| {
                    s.starting = false;
                    match result {
                        Ok(run) => {
                            s.run = Some(run);
                            s.editing = false;
                        }
                        Err(err) => {
                            s.runs_checked = false;
                            s.error = Some(err);
                        }
                    }
                    cx.notify();
                });
                if started {
                    poll(&target, &state, w, cx);
                } else if target.is_current(ws) {
                    w.defer(cx, move |w, cx| fetch(&target, &state, false, w, cx));
                }
            },
        );
    });
}

fn start_body(
    workflow_id: &str,
    message_id: &str,
    editor: &Entity<TextareaState>,
    cx: &App,
) -> Option<Value> {
    let current = editor.read(cx).value();
    let input = validated_input(current.as_ref())?;
    Some(json!({"workflow_id": workflow_id, "message_id": message_id, "input": input}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_uses_the_run_snapshot_and_only_previews_a_matching_draft() {
        let mut definition = json!({
            "draft": {"nodes": [{"id": "current-draft"}]},
            "published_version": 2,
            "unpublished_changes": false
        });
        assert_eq!(
            displayed_graph(None, Some(&definition)),
            definition.get("draft")
        );
        definition["unpublished_changes"] = json!(true);
        assert!(displayed_graph(None, Some(&definition)).is_none());
        assert!(is_published(&definition));
        let run = json!({"version": 1, "graph": {"nodes": [{"id": "from-run"}]}});
        assert_eq!(
            displayed_graph(Some(&run), Some(&definition)),
            run.get("graph")
        );
    }

    #[test]
    fn workflow_list_blocks_duplicate_launches_and_matches_existing_runs() {
        let results = json!({"runs": [
            {"id": "one", "chat_id": "chat", "workflow_id": "wanted"},
            {"id": "two", "chat_id": "other", "message_id": "reply", "workflow_id": "wanted"},
            {"id": "three", "chat_id": "chat", "message_id": "reply", "workflow_id": "other"}
        ]});
        let matched = linked_run(&results, "chat", "reply").unwrap();
        assert_eq!(matched["id"], "three");
        assert!(!belongs_to_workflow(&matched, "wanted"));
        assert!(belongs_to_workflow(
            &json!({"id": "deleted-workflow-run"}),
            "wanted"
        ));

        let mut state = ViewState {
            definition: Some(json!({"published_version": 1})),
            ..Default::default()
        };
        assert!(!can_start(&state));
        state.runs_checked = true;
        assert!(can_start(&state));
        state.run = Some(matched);
        assert!(!can_start(&state));
    }

    #[test]
    fn workflow_artifacts_reject_invalid_image_ids_and_deduplicate_step_images() {
        let run = json!({
            "id": "run",
            "images": [{"id": "../bad"}, {"id": "one", "attempt": 1}, {"id": "two", "attempt": 2}],
            "steps": [{"node_id": "gen", "attempt": 2, "images": [{"id": "two"}, {"id": "three"}]}]
        });
        let paths: Vec<_> = collect_run_artifacts(&run)
            .into_iter()
            .filter_map(|a| a.preview_path().map(str::to_owned))
            .collect();
        assert_eq!(
            paths,
            [
                "/api/v1/workflow-runs/run/images/two/content",
                "/api/v1/workflow-runs/run/images/three/content",
                "/api/v1/workflow-runs/run/images/one/content",
            ]
        );
        assert!(collect_run_artifacts(&json!({"id": "run"})).is_empty());
    }

    #[test]
    fn workflow_revalidates_the_original_proposal_and_counts_unicode_characters() {
        let id = "01a1bc65-d1cf-748a-8632-82b3f8ba9c9c";
        let proposal = cards::parse_rb_workflow_run(format!("{id}\nFirst input")).unwrap();
        let reply = format!("```workflow-run title\n{id}\nFirst input\n```");
        assert!(proposes_workflow(&reply, &proposal));
        assert!(!proposes_workflow(
            &reply.replace("First input", "Changed input"),
            &proposal
        ));
        assert!(validated_input(&"é".repeat(20_000)).is_some());
        assert!(validated_input(&"é".repeat(20_001)).is_none());
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn workflow_start_body_reads_the_current_editor_value(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let handle = cx.open_window(size(px(400.), px(300.)), |w, cx| {
            let workspace = cx.new(|cx| Workspace::new(w, cx));
            gpui_component::Root::new(workspace, w, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.update(|w, cx| {
            let editor = cx.new(|cx| TextareaState::new(w, cx).default_value("Original"));
            let payload = |cx: &App| start_body("workflow", "reply", &editor, cx);
            assert_eq!(payload(cx).unwrap()["input"], "Original");
            editor.update(cx, |field, cx| field.set_value("  Edited\ninput  ", w, cx));
            assert_eq!(
                payload(cx).unwrap(),
                json!({"workflow_id": "workflow", "message_id": "reply", "input": "Edited\ninput"})
            );
            editor.update(cx, |field, cx| field.set_value("  ", w, cx));
            assert!(payload(cx).is_none());
        });
    }

    #[test]
    fn workflow_status_uses_the_latest_step_attempt_for_human_gates() {
        let mut run = json!({
            "state":"waiting",
            "graph":{"nodes":[{"id":"review","type":"gate"},{"id":"other","type":"agent"}]},
            "steps":[{"node_id":"review","attempt":1,"state":"waiting"},
                     {"node_id":"review","attempt":2,"state":"done"},
                     {"node_id":"other","attempt":1,"state":"waiting"}]
        });
        assert!(!waiting_for_gate(&run));
        run["steps"][1]["state"] = json!("waiting");
        assert!(waiting_for_gate(&run));
        run["state"] = json!("stopped");
        assert!(!waiting_for_gate(&run));
    }

    #[test]
    fn workflow_input_summary_collapses_long_briefs_and_keeps_short_ones_intact() {
        let short = "Generate a tavern rooftop map.\nKeep the 15x15 grid subtle.";
        let summary = summarize_input(short);
        assert!(!summary.truncated);
        assert_eq!(summary.lines, 2);
        assert_eq!(summary.preview, short);

        let long = (1..=14)
            .map(|i| {
                format!(
                    "- Bullet {i}: Architectural layout and elevation tier detail with shadows."
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let summary = summarize_input(&long);
        assert!(summary.truncated);
        assert_eq!(summary.lines, 14);
        assert!(summary.chars > INPUT_PREVIEW_MAX_CHARS);
        assert!(summary.preview.lines().count() <= INPUT_PREVIEW_MAX_LINES);
        assert!(summary.preview.chars().count() <= INPUT_PREVIEW_MAX_CHARS + 2);
        assert_eq!(format_count(1840), "1,840");
    }

    #[test]
    fn workflow_step_badges_reflect_node_types_and_live_states() {
        let agent = json!({"type": "agent", "config": {}});
        assert_eq!(step_badge(&agent, None), Some(("Agent".into(), MUTED)));

        let image_agent = json!({"type": "agent", "config": {"images": true}});
        assert_eq!(
            step_badge(&image_agent, None),
            Some(("Agent · Image".into(), hig::BLUE))
        );

        let gate = json!({"type": "gate", "config": {"max_attempts": 5}});
        assert_eq!(
            step_badge(&gate, None),
            Some(("Approval gate · up to 5×".into(), hig::ORANGE))
        );
        assert_eq!(
            step_badge(&gate, Some("waiting")),
            Some(("Needs approval".into(), hig::ORANGE))
        );

        let library = json!({"type": "library", "config": {}});
        assert_eq!(
            step_badge(&library, None),
            Some(("Library".into(), hig::GREEN))
        );

        let chat = json!({"type": "chat", "config": {}});
        assert_eq!(step_badge(&chat, None), Some(("Chat".into(), hig::GREEN)));
        assert_eq!(
            step_badge(&chat, Some("done")),
            Some(("Complete".into(), hig::GREEN))
        );
    }

    #[test]
    fn workflow_subtitle_summarizes_version_steps_and_gates() {
        let nodes_val = [
            json!({"type": "agent"}),
            json!({"type": "gate"}),
            json!({"type": "chat"}),
        ];
        let nodes: Vec<&Value> = nodes_val.iter().collect();
        let def = json!({"published_version": 1});
        assert_eq!(
            workflow_subtitle(&nodes, Some(&def), true, "wf-1"),
            "Published v1  ·  3 steps  ·  1 approval gate"
        );
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn workflow_card_wraps_long_input_and_toggles_disclosure(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let long_input = (1..=12)
            .map(|i| {
                format!(
                    "- Tier {i}: Blackstaff Tower obsidian rooftop spur with crisp orthographic 90-degree shadows and a centered 15x15 square grid."
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let card = cards::RbWorkflowRunCard {
            workflow_id: "01a21db5-3197-7b3d-aaf6-28dd8c1342d4".into(),
            input: long_input,
        };
        let handle = cx.open_window(size(px(640.), px(720.)), |w, cx| {
            struct Host(cards::RbWorkflowRunCard);
            impl Render for Host {
                fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                    div().w(px(600.)).p_4().child(workflow(
                        frame::surface(frame::Presentation::Contained),
                        &self.0,
                        None,
                        w,
                        cx,
                    ))
                }
            }
            let view = cx.new(|_| Host(card));
            gpui_component::Root::new(view, w, cx)
        });
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        let preview = ui.debug_bounds("workflow-input-preview").unwrap();
        // Preview must fit inside the 600px card container without horizontal clipping.
        assert!(
            preview.right() <= px(600.),
            "input preview overflowed container: {preview:?}"
        );
        let collapsed_height = preview.size.height;
        let toggle = ui.debug_bounds("workflow-toggle-input").unwrap();
        ui.simulate_click(toggle.center(), Default::default());
        ui.run_until_parked();
        let expanded = ui.debug_bounds("workflow-input-preview").unwrap();
        assert!(
            expanded.size.height > collapsed_height,
            "expanding long input should grow preview height"
        );
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn workflow_artifacts_section_renders_hero_and_opens_fullscreen_lightbox(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_component::init);
        let run = json!({
            "id": "run-14",
            "name": "2D Top-Down Battlemap Generator (16x24)",
            "state": "done",
            "graph": {
                "nodes": [
                    {"id": "bp", "type": "agent", "title": "Design Battlemap Blueprint"},
                    {"id": "gen", "type": "agent", "title": "Generate 16x24 Battlemap"},
                    {"id": "gate", "type": "gate", "title": "Approve or Rerun Battlemap"},
                    {"id": "lib", "type": "library", "title": "Save to Library"}
                ]
            },
            "steps": [
                {"node_id": "bp", "attempt": 1, "state": "done", "output": "## Composition\n- Center astrolabe dais with 4 corner buttresses."},
                {"node_id": "gen", "attempt": 2, "state": "done", "output": "Done"},
                {"node_id": "gate", "attempt": 2, "state": "done", "decision": "approve", "note": "Looks great!"},
                {"node_id": "lib", "attempt": 1, "state": "done", "output": "Saved"}
            ],
            "images": [
                {"id": "img-1", "node_id": "gen", "attempt": 1, "filename": "blackstaff-v1.png", "content_type": "image/png", "size_bytes": 3_100_000},
                {"id": "img-2", "node_id": "gen", "attempt": 2, "filename": "blackstaff-final.png", "content_type": "image/png", "size_bytes": 4_200_000}
            ]
        });
        let artifacts = collect_run_artifacts(&run);
        let make_png = || {
            let mut buf = std::io::Cursor::new(Vec::new());
            image::RgbaImage::new(240, 360)
                .write_to(&mut buf, image::ImageFormat::Png)
                .unwrap();
            Arc::new(Image::from_bytes(ImageFormat::Png, buf.into_inner()))
        };
        let mut cached = HashMap::new();
        let mut states = HashMap::new();
        for art in &artifacts {
            if let Some(p) = art.preview_path() {
                let im = make_png();
                cached.insert(p.to_owned(), im.clone());
                states.insert(p.to_owned(), Ok(Some(im)));
            }
        }

        struct Host {
            artifacts: Vec<RunArtifact>,
            cached: HashMap<String, Arc<Image>>,
            states: HashMap<String, Result<Option<Arc<Image>>, &'static str>>,
        }
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let arts = self.artifacts.clone();
                let cached = self.cached.clone();
                let states = self.states.clone();
                div()
                    .id("wf-card-host")
                    .w(px(680.))
                    .p_4()
                    .child(ArtifactLightbox {
                        run_name: "2D Top-Down Battlemap Generator (16x24)".into(),
                        artifacts: arts.clone(),
                        client: None,
                        cached_images: cached.clone(),
                        on_request_preview: None,
                        on_open_library: None,
                        body: Box::new(move |launch| {
                            render_artifacts_section(
                                &arts,
                                &cached,
                                &states,
                                None,
                                Some("run-14"),
                                Some(&launch),
                                None,
                            )
                        }),
                    })
            }
        }

        let handle = cx.open_window(size(px(900.), px(760.)), |w, cx| {
            let view = cx.new(|_| Host {
                artifacts,
                cached,
                states,
            });
            gpui_component::Root::new(view, w, cx)
        });
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();

        // Hero artifact is taller than the old 95px strip and clickable to open lightbox.
        let hero = ui.debug_bounds("workflow-artifact-hero").unwrap();
        assert!(hero.size.height >= px(260.), "hero too short: {hero:?}");
        ui.simulate_click(hero.center(), Default::default());
        ui.run_until_parked();
        assert!(ui.debug_bounds("artifact-lightbox-picture").is_some());

        // Escape returns cleanly to card; clicking superseded attempt chip opens compare mode.
        ui.simulate_keystrokes("escape");
        ui.run_until_parked();
        assert!(ui.debug_bounds("card-overlay").is_none());

        let chip = ui.debug_bounds("workflow-artifact-chip-1").unwrap();
        ui.simulate_click(chip.center(), Default::default());
        ui.run_until_parked();
        assert!(ui.debug_bounds("artifact-compare-stage").is_some());
    }
}
