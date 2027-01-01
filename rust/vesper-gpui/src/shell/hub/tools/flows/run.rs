//! Redesigned Workflow Run workspace with an Artifacts Gallery, docked Artifact
//! Inspector, clickable fullscreen lightbox, Steps & Graph view, and Input tab.
use super::*;
use crate::shell::viewer::workflow_artifacts::{
    ArtifactLightbox, LibraryCallback, LightboxLauncher, PreviewCallback, RunArtifact,
    RunArtifactKind, approval_summary, collect_run_artifacts, copy_artifact, download_artifact,
    format_bytes, format_duration, has_saved_library_step, image_dimensions,
};
use std::{collections::HashMap, rc::Rc, sync::Arc};

fn run_waiting_for_gate(r: &Value) -> bool {
    active(r)
        && array(&r["graph"], "nodes").iter().any(|node| {
            node["type"] == "gate"
                && array(r, "steps")
                    .iter()
                    .filter(|s| s["node_id"] == node["id"])
                    .max_by_key(|s| n(s, "attempt"))
                    .is_some_and(|s| s["state"] == "waiting")
        })
}

fn short_run_label(id: &str) -> String {
    let tail: String = id
        .chars()
        .rev()
        .take(6)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    if tail.is_empty() {
        "Run".into()
    } else {
        format!("Run {tail}")
    }
}

fn run_status_meta(r: &Value) -> (&'static str, u32) {
    if run_waiting_for_gate(r) {
        return ("Needs approval", GOLD);
    }
    match field(r, "state") {
        "done" => ("Complete", GREEN),
        "running" => ("Running", BLUE),
        "waiting" => ("Waiting", GOLD),
        "failed" | "error" => ("Failed", RED),
        "stopped" | "cancelled" => ("Stopped", MUTED),
        _ => ("Active", MUTED),
    }
}

impl Workspace {
    pub(super) fn run_screen(&self, r: &Value, width: f32, cx: &Cx) -> Div {
        let key = string(r, "id");
        let f = &self.hub.tools.flow;
        let artifacts = collect_run_artifacts(r);
        let waiting_gate = run_waiting_for_gate(r);
        // Default completed (or artifact-bearing, non-blocked) runs to Artifacts;
        // active/waiting runs or runs without artifacts open on Steps & Graph.
        let active_tab = f
            .run_tab
            .unwrap_or(if !artifacts.is_empty() && !waiting_gate {
                0
            } else {
                1
            });

        let mut cached_images: HashMap<String, Arc<Image>> = HashMap::new();
        for art in &artifacts {
            if let Some(path) = art.preview_path()
                && let Ok(Some(im)) = self.media.picture(path)
            {
                cached_images.insert(path.to_owned(), im);
            }
        }

        let weak_ws = cx.entity().downgrade();
        let on_request_preview: PreviewCallback =
            Rc::new(move |path: String, w: &mut Window, cx: &mut App| {
                let _ = weak_ws.update(cx, |ws, cx| {
                    if matches!(ws.media.picture(&path), Ok(None)) {
                        ws.load_preview(path, w, cx);
                    }
                });
            });
        let weak_lib = cx.entity().downgrade();
        let on_open_library: LibraryCallback = Rc::new(move |w: &mut Window, cx: &mut App| {
            let _ = weak_lib.update(cx, |ws, cx| ws.hub_open("/library", w, cx));
        });

        let run_val = r.clone();
        let arts_for_body = artifacts.clone();
        let cached_for_body = cached_images.clone();
        let ws_entity = cx.entity().downgrade();
        let client_for_body = self.client.clone();
        let flow_snapshot = (
            active_tab,
            f.artifact_filter,
            f.selected_artifact.clone(),
            f.run_inspector_hidden,
            f.run_notice.clone(),
            f.node.clone(),
            f.follow,
        );
        let graph_view = if active_tab == 1 {
            Some(self.flow_graph(&r["graph"], Some(r), false, false, cx))
        } else {
            None
        };

        div().flex_1().min_h_0().w_full().flex().flex_col().child(
            div()
                .id(SharedString::from(format!("workflow-run-screen-{key}")))
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .child(ArtifactLightbox {
                    run_name: string(r, "name"),
                    artifacts,
                    client: self.client.clone(),
                    cached_images,
                    on_request_preview: Some(on_request_preview),
                    on_open_library: Some(on_open_library),
                    body: Box::new(move |launch| {
                        render_run_workspace(
                            &run_val,
                            &arts_for_body,
                            &cached_for_body,
                            width,
                            flow_snapshot,
                            graph_view,
                            client_for_body,
                            ws_entity,
                            launch,
                        )
                    }),
                }),
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn render_run_workspace(
    r: &Value,
    artifacts: &[RunArtifact],
    cached_images: &HashMap<String, Arc<Image>>,
    width: f32,
    state: (
        usize,
        usize,
        Option<String>,
        bool,
        Option<String>,
        String,
        bool,
    ),
    graph_view: Option<Div>,
    client: Option<crate::live::Client>,
    ws: WeakEntity<Workspace>,
    launch: LightboxLauncher,
) -> Div {
    let (
        active_tab,
        artifact_filter,
        selected_artifact_id,
        inspector_hidden,
        run_notice,
        selected_node,
        follow,
    ) = state;
    let key = string(r, "id");
    let wf_id = string(r, "workflow_id");
    let wf_name = string(r, "name");
    let chat_id = string(r, "chat_id");
    let run_input = string(r, "input");
    let (status_text, status_color) = run_status_meta(r);
    let docked = width >= 960.;

    let nodes = array(&r["graph"], "nodes");
    let step_count = nodes.iter().filter(|n| n["type"] != "trigger").count();
    let max_attempt = array(r, "steps")
        .iter()
        .map(|s| n(s, "attempt"))
        .max()
        .unwrap_or(1)
        .max(1);
    let mut meta_parts = Vec::with_capacity(4);
    if let Some(dur) = format_duration(field(r, "created_at"), field(r, "finished_at")) {
        meta_parts.push(dur);
    }
    if step_count > 0 {
        meta_parts.push(hig::count(step_count as i64, "step", "steps"));
    }
    if max_attempt > 1 {
        meta_parts.push(hig::count(max_attempt, "attempt", "attempts"));
    }
    if has_saved_library_step(r) {
        meta_parts.push("Saved to Library".into());
    }

    // Breadcrumb bar: Workflows / <workflow> / Run <short>
    let ws_bc_all = ws.clone();
    let ws_bc_wf = ws.clone();
    let wf_path = format!("/workflows/{wf_id}");
    let breadcrumb = div()
        .w_full()
        .px_5()
        .py_2()
        .bg(rgb(SIDE))
        .border_b_1()
        .border_color(rgb(hig::LINE))
        .flex()
        .items_center()
        .gap_2()
        .child(
            Button::new("run-bc-all")
                .ghost()
                .small()
                .label("Workflows")
                .on_click(move |_, w, cx| {
                    let _ = ws_bc_all.update(cx, |s, cx| {
                        s.hub.tools.flow = Flow::default();
                        s.choose_tool(Route::Workflows, w, cx);
                    });
                }),
        )
        .child(muted("/"))
        .when(!wf_id.is_empty(), |row| {
            let wf_name_bc = wf_name.clone();
            row.child(
                Button::new("run-bc-wf")
                    .ghost()
                    .small()
                    .label(wf_name_bc)
                    .on_click(move |_, w, cx| {
                        let _ = ws_bc_wf.update(cx, |s, cx| s.hub_open(&wf_path, w, cx));
                    }),
            )
            .child(muted("/"))
        })
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(TEXT))
                .child(short_run_label(&key)),
        );

    // Segmented tabs: Artifacts · N | Steps & Graph | Input
    let mut tabs = row()
        .flex_wrap()
        .gap_1()
        .p_1()
        .rounded(px(8.))
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER));
    let tab_labels = [
        if artifacts.is_empty() {
            "Artifacts".to_owned()
        } else {
            format!("Artifacts · {}", artifacts.len())
        },
        "Steps & Graph".to_owned(),
        "Input".to_owned(),
    ];
    for (i, label_text) in tab_labels.into_iter().enumerate() {
        let ws_tab = ws.clone();
        let debug_name = match i {
            0 => "run-tab-artifacts",
            1 => "run-tab-steps",
            _ => "run-tab-input",
        };
        tabs = tabs.child(
            tab(("run-tab", i), label_text, active_tab == i)
                .debug_selector(move || debug_name.into())
                .on_click(move |_, _, cx| {
                    let _ = ws_tab.update(cx, |s, cx| {
                        s.hub.tools.flow.run_tab = Some(i);
                        cx.notify();
                    });
                }),
        );
    }

    // Header action buttons
    let ws_chat = ws.clone();
    let ws_stop = ws.clone();
    let ws_rerun = ws.clone();
    let ws_insp = ws.clone();
    let stop_path = format!("workflow-runs/{key}/stop");
    let chat_path = format!("/chat/{chat_id}");
    let rerun_wf_id = wf_id.clone();
    let rerun_wf_name = wf_name.clone();
    let rerun_chat_id = chat_id.clone();
    let rerun_input = run_input.clone();

    let status_pill = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded_full()
        .bg(rgb(status_color).opacity(0.15))
        .px(px(10.))
        .py(px(3.))
        .child(div().size(px(6.)).rounded_full().bg(rgb(status_color)))
        .child(
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(status_color))
                .child(status_text),
        );

    let header = stack()
        .gap_3()
        .px_5()
        .py_3()
        .bg(rgb(hig::CHROME))
        .border_b_1()
        .border_color(rgb(hig::LINE))
        .child(
            row()
                .flex_wrap()
                .gap_3()
                .child(
                    row()
                        .flex_1()
                        .min_w(px(220.))
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(17.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(rgb(TEXT))
                                .truncate()
                                .child(wf_name.clone()),
                        )
                        .child(status_pill),
                )
                .when(active(r), |bar| {
                    bar.child(
                        Button::new("run-stop")
                            .small()
                            .danger()
                            .label("Stop…")
                            .on_click(move |_, _, cx| {
                                let _ = ws_stop.update(cx, |s, cx| {
                                    s.ask(
                                        "Stop this run?".into(),
                                        Method::POST,
                                        stop_path.clone(),
                                        None,
                                        cx,
                                    )
                                });
                            }),
                    )
                })
                .when(!chat_id.is_empty(), |bar| {
                    bar.child(
                        Button::new("run-open-chat")
                            .small()
                            .outline()
                            .label("Open chat")
                            .on_click(move |_, w, cx| {
                                let _ = ws_chat.update(cx, |s, cx| s.hub_open(&chat_path, w, cx));
                            }),
                    )
                })
                .when(!wf_id.is_empty() && !chat_id.is_empty(), |bar| {
                    bar.child(
                        Button::new("run-again")
                            .small()
                            .primary()
                            .icon(Glyph::Play)
                            .label("Run again")
                            .on_click(move |_, w, cx| {
                                let _ = ws_rerun.update(cx, |s, cx| {
                                    s.workflow_form(
                                        &rerun_chat_id,
                                        &rerun_wf_name,
                                        &rerun_wf_id,
                                        &rerun_input,
                                        w,
                                        cx,
                                    );
                                });
                            }),
                    )
                }),
        )
        .child(
            row()
                .flex_wrap()
                .gap_3()
                .child(tabs)
                .child(muted(meta_parts.join("  ·  ")).flex_1())
                .when(active_tab != 2, |bar| {
                    bar.child(
                        Button::new("run-toggle-inspector")
                            .debug_selector(|| "run-toggle-inspector".into())
                            .small()
                            .outline()
                            .label(if inspector_hidden {
                                "Show inspector"
                            } else {
                                "Inspector"
                            })
                            .on_click(move |_, _, cx| {
                                let _ = ws_insp.update(cx, |s, cx| {
                                    s.hub.tools.flow.run_inspector_hidden ^= true;
                                    cx.notify();
                                });
                            }),
                    )
                }),
        );

    let body = match active_tab {
        0 => render_artifacts_tab(
            r,
            artifacts,
            cached_images,
            docked,
            artifact_filter,
            selected_artifact_id.as_deref(),
            inspector_hidden,
            run_notice.as_deref(),
            client,
            ws,
            launch,
        ),
        1 => render_steps_tab(
            r,
            artifacts,
            cached_images,
            graph_view,
            docked,
            inspector_hidden,
            &selected_node,
            follow,
            ws,
            launch,
        ),
        _ => render_input_tab(r, &run_input),
    };

    stack()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(breadcrumb)
        .child(header)
        .child(body)
}

#[allow(clippy::too_many_arguments)]
fn render_artifacts_tab(
    r: &Value,
    artifacts: &[RunArtifact],
    cached_images: &HashMap<String, Arc<Image>>,
    docked: bool,
    filter: usize,
    selected_id: Option<&str>,
    inspector_hidden: bool,
    notice: Option<&str>,
    client: Option<crate::live::Client>,
    ws: WeakEntity<Workspace>,
    launch: LightboxLauncher,
) -> Div {
    let image_count = artifacts.iter().filter(|a| a.is_image()).count();
    let doc_count = artifacts.len().saturating_sub(image_count);
    let filtered: Vec<(usize, &RunArtifact)> = artifacts
        .iter()
        .enumerate()
        .filter(|(_, a)| match filter {
            1 => a.is_image(),
            2 => !a.is_image(),
            _ => true,
        })
        .collect();

    let selected_pair = selected_id
        .and_then(|id| artifacts.iter().enumerate().find(|(_, a)| a.id == id))
        .or_else(|| filtered.first().copied())
        .or_else(|| artifacts.first().map(|a| (0, a)));

    // Filter pills + Compare attempts toggle
    let mut filter_bar = row().flex_wrap().gap_2();
    for (idx, text) in [
        format!("All ({})", artifacts.len()),
        format!("Images ({image_count})"),
        format!("Text & Docs ({doc_count})"),
    ]
    .into_iter()
    .enumerate()
    {
        let active_pill = filter == idx;
        let ws_f = ws.clone();
        filter_bar = filter_bar.child(
            Button::new(("artifact-filter", idx))
                .debug_selector(move || format!("artifact-filter-{idx}"))
                .small()
                .when(active_pill, |b| b.primary())
                .when(!active_pill, |b| b.outline())
                .label(text)
                .on_click(move |_, _, cx| {
                    let _ = ws_f.update(cx, |s, cx| {
                        s.hub.tools.flow.artifact_filter = idx;
                        cx.notify();
                    });
                }),
        );
    }
    filter_bar = filter_bar
        .child(div().flex_1())
        .when(image_count >= 2, |bar| {
            bar.child(
                Button::new("run-compare-attempts")
                    .debug_selector(|| "run-compare-attempts".into())
                    .small()
                    .outline()
                    .icon(Glyph::Columns2)
                    .label("Compare attempts")
                    .on_click(launch.open(0, true)),
            )
        });

    let mut gallery = stack().gap_4().p_5().child(filter_bar);

    if !field(r, "error").is_empty() {
        gallery = gallery.child(
            card()
                .border_color(rgb(RED).opacity(0.4))
                .child(label(string(r, "error")).text_color(rgb(RED))),
        );
    }

    if filtered.is_empty() {
        let ws_steps = ws.clone();
        gallery = gallery.child(
            card()
                .child(label("No artifacts in this view yet"))
                .child(muted(
                    "Generated images and step blueprints appear here automatically as the run completes.",
                ))
                .child(
                    row().child(
                        Button::new("empty-open-steps")
                            .small()
                            .outline()
                            .label("Inspect steps & graph")
                            .on_click(move |_, _, cx| {
                                let _ = ws_steps.update(cx, |s, cx| {
                                    s.hub.tools.flow.run_tab = Some(1);
                                    cx.notify();
                                });
                            }),
                    ),
                ),
        );
    } else {
        // Image cards grid
        let image_cards: Vec<_> = filtered
            .iter()
            .copied()
            .filter(|(_, a)| a.is_image())
            .collect();
        if !image_cards.is_empty() {
            let mut grid = div().w_full().flex().flex_wrap().gap_4();
            for (orig_idx, art) in image_cards {
                let is_selected = selected_pair.is_some_and(|(si, _)| si == orig_idx);
                let cached = art
                    .preview_path()
                    .and_then(|p| cached_images.get(p).cloned());
                let (badge_text, badge_color) = art.attempt_badge();
                let dims = cached
                    .as_ref()
                    .and_then(|im| image_dimensions(im))
                    .map(|(w, h)| format!("{w}×{h}"))
                    .unwrap_or_else(|| art.format_short().to_owned());
                let ws_sel = ws.clone();
                let art_id = art.id.clone();

                let preview = div()
                    .w_full()
                    .h(px(220.))
                    .rounded(px(8.))
                    .bg(rgb(hig::SUNKEN))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .overflow_hidden()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p_2()
                    .map(|box_div| {
                        if let Some(im) = cached {
                            box_div.child(img(im).size_full().object_fit(ObjectFit::Contain))
                        } else {
                            box_div.child(muted("Loading image…"))
                        }
                    })
                    .child(
                        div()
                            .absolute()
                            .top_2()
                            .left_2()
                            .px_2()
                            .py(px(2.))
                            .rounded(px(6.))
                            .bg(rgb(hig::CHROME))
                            .border_1()
                            .border_color(rgb(badge_color).opacity(0.4))
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(badge_color))
                            .child(badge_text),
                    )
                    .child(
                        div().absolute().top_2().right_2().child(
                            Button::new(("card-expand", orig_idx))
                                .debug_selector(move || format!("run-artifact-expand-{orig_idx}"))
                                .small()
                                .outline()
                                .bg(rgb(hig::CHROME))
                                .icon(Glyph::Maximize)
                                .accessibility_label(format!("Inspect {}", art.filename))
                                .tooltip("Open fullscreen viewer")
                                .on_click(launch.open(orig_idx, false)),
                        ),
                    );

                grid = grid.child(
                    div()
                        .id(("run-artifact-card", orig_idx))
                        .debug_selector(move || format!("run-artifact-card-{orig_idx}"))
                        .flex_1()
                        .min_w(px(270.))
                        .max_w(px(420.))
                        .p_3()
                        .rounded(px(12.))
                        .bg(rgb(SURFACE))
                        .border_1()
                        .border_color(rgb(if is_selected { BLUE } else { BORDER }))
                        .cursor_pointer()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .on_click(move |_, _, cx| {
                            let _ = ws_sel.update(cx, |s, cx| {
                                s.hub.tools.flow.selected_artifact = Some(art_id.clone());
                                s.hub.tools.flow.run_notice = None;
                                cx.notify();
                            });
                        })
                        .child(preview)
                        .child(
                            row()
                                .gap_2()
                                .child(
                                    stack()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.))
                                        .child(label(art.filename.clone()).truncate())
                                        .child(
                                            muted(format!("{}  ·  {dims}", art.step_title))
                                                .truncate(),
                                        ),
                                )
                                .when(art.saved_to_library, |r| r.child(chip("In Library", GREEN))),
                        ),
                );
            }
            gallery = gallery.child(grid);
        }

        // Document / Markdown output cards
        let doc_cards: Vec<_> = filtered
            .iter()
            .copied()
            .filter(|(_, a)| !a.is_image())
            .collect();
        for (orig_idx, art) in doc_cards {
            let is_selected = selected_pair.is_some_and(|(si, _)| si == orig_idx);
            let excerpt = match &art.kind {
                RunArtifactKind::Document { excerpt, .. } => excerpt.clone(),
                RunArtifactKind::Image { .. } => String::new(),
            };
            let ws_sel = ws.clone();
            let art_id = art.id.clone();
            gallery = gallery.child(
                div()
                    .id(("run-artifact-card", orig_idx))
                    .debug_selector(move || format!("run-artifact-card-{orig_idx}"))
                    .w_full()
                    .p_4()
                    .rounded(px(12.))
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(if is_selected { BLUE } else { BORDER }))
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .on_click(move |_, _, cx| {
                        let _ = ws_sel.update(cx, |s, cx| {
                            s.hub.tools.flow.selected_artifact = Some(art_id.clone());
                            s.hub.tools.flow.run_notice = None;
                            cx.notify();
                        });
                    })
                    .child(
                        row()
                            .gap_3()
                            .child(
                                div()
                                    .size(px(34.))
                                    .flex_none()
                                    .rounded(px(8.))
                                    .bg(rgb(BLUE).opacity(0.15))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(BLUE))
                                    .child("MD"),
                            )
                            .child(
                                stack()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(label(art.step_title.clone()).truncate())
                                    .child(muted(format!(
                                        "Step {}  ·  Markdown  ·  {}",
                                        art.step_index,
                                        format_bytes(art.size_bytes)
                                    ))),
                            )
                            .child(
                                Button::new(("doc-read-full", orig_idx))
                                    .debug_selector(move || format!("doc-read-full-{orig_idx}"))
                                    .small()
                                    .outline()
                                    .label("Read full")
                                    .on_click(launch.open(orig_idx, false)),
                            ),
                    )
                    .when(!excerpt.is_empty(), |card_div| {
                        card_div.child(
                            div()
                                .w_full()
                                .p_3()
                                .rounded(px(8.))
                                .bg(rgb(hig::SUNKEN))
                                .border_1()
                                .border_color(rgb(hig::LINE))
                                .text_size(px(12.5))
                                .text_color(rgb(MUTED))
                                .child(excerpt),
                        )
                    }),
            );
        }
    }

    let inspector = if inspector_hidden {
        None
    } else {
        Some(render_artifact_inspector(
            r,
            selected_pair,
            cached_images,
            docked,
            notice,
            client,
            ws,
            launch,
        ))
    };

    if docked {
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .child(
                div()
                    .id("run-artifacts-scroll")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_y_scroll()
                    .child(gallery),
            )
            .children(inspector)
    } else {
        div().flex_1().min_h_0().w_full().flex().flex_col().child(
            div()
                .id("run-artifacts-narrow")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .child(gallery.children(inspector)),
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn render_artifact_inspector(
    r: &Value,
    selected: Option<(usize, &RunArtifact)>,
    cached_images: &HashMap<String, Arc<Image>>,
    docked: bool,
    notice: Option<&str>,
    client: Option<crate::live::Client>,
    ws: WeakEntity<Workspace>,
    launch: LightboxLauncher,
) -> Div {
    let mut inner = stack().gap_3().child(
        row()
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(MUTED))
                    .child("ARTIFACT INSPECTOR")
                    .flex_1(),
            )
            .child(muted("Click preview to zoom")),
    );

    if let Some((idx, art)) = selected {
        let cached = art
            .preview_path()
            .and_then(|p| cached_images.get(p).cloned());
        // Clickable preview stage
        let preview_box = match &art.kind {
            RunArtifactKind::Image { .. } => div()
                .id("run-inspector-preview")
                .debug_selector(|| "run-inspector-preview".into())
                .w_full()
                .h(px(220.))
                .rounded(px(8.))
                .bg(rgb(hig::SUNKEN))
                .border_1()
                .border_color(rgb(BORDER))
                .overflow_hidden()
                .p_2()
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .on_click(launch.open(idx, false))
                .map(|b| {
                    if let Some(im) = cached.clone() {
                        b.child(img(im).size_full().object_fit(ObjectFit::Contain))
                    } else {
                        b.child(muted("Loading preview…"))
                    }
                }),
            RunArtifactKind::Document { text, .. } => div()
                .id("run-inspector-doc-preview")
                .w_full()
                .max_h(px(220.))
                .overflow_y_scroll()
                .p_3()
                .rounded(px(8.))
                .bg(rgb(hig::SUNKEN))
                .border_1()
                .border_color(rgb(BORDER))
                .text_size(px(12.5))
                .text_color(rgb(TEXT))
                .child(text.chars().take(600).collect::<String>()),
        };
        inner = inner.child(preview_box);

        // Primary fullscreen action
        inner = inner.child(
            Button::new("run-open-fullscreen")
                .debug_selector(|| "run-open-fullscreen".into())
                .primary()
                .w_full()
                .icon(Glyph::Maximize)
                .label("Open fullscreen viewer")
                .on_click(launch.open(idx, false)),
        );

        // Secondary actions row (In Library, Download, Copy)
        let ws_lib = ws.clone();
        let art_dl = art.clone();
        let cached_dl = cached.clone();
        let ws_dl = ws.clone();
        let art_cp = art.clone();
        let cached_cp = cached.clone();
        let ws_cp = ws.clone();
        inner = inner.child(
            row()
                .flex_wrap()
                .gap_2()
                .when(art.saved_to_library, |r| {
                    r.child(
                        Button::new("insp-open-library")
                            .small()
                            .outline()
                            .flex_1()
                            .icon(Glyph::ArrowUpRight)
                            .label("In Library")
                            .on_click(move |_, w, cx| {
                                let _ = ws_lib.update(cx, |s, cx| s.hub_open("/library", w, cx));
                            }),
                    )
                })
                .child(
                    Button::new("insp-download")
                        .debug_selector(|| "insp-download".into())
                        .small()
                        .outline()
                        .flex_1()
                        .icon(Glyph::Download)
                        .label(format!("Download {}", art.format_short()))
                        .on_click(move |_, w, cx| {
                            let ws_dl = ws_dl.clone();
                            download_artifact(
                                &art_dl,
                                client.clone(),
                                cached_dl.clone(),
                                w,
                                cx,
                                Rc::new(move |msg, cx| {
                                    let _ = ws_dl.update(cx, |s, cx| {
                                        s.hub.tools.flow.run_notice = msg;
                                        cx.notify();
                                    });
                                }),
                            );
                        }),
                )
                .child(
                    Button::new("insp-copy")
                        .small()
                        .outline()
                        .icon(Glyph::Copy)
                        .accessibility_label("Copy artifact")
                        .tooltip("Copy to clipboard")
                        .on_click(move |_, _, cx| {
                            if copy_artifact(&art_cp, cached_cp.clone(), cx) {
                                let _ = ws_cp.update(cx, |s, cx| {
                                    s.hub.tools.flow.run_notice = Some("Copied".into());
                                    cx.notify();
                                });
                            }
                        }),
                ),
        );

        if let Some(msg) = notice {
            inner = inner.child(chip(msg.to_owned(), GREEN));
        }

        // Metadata details
        let detail_row = |k: &'static str, v: String, color: u32| {
            row().gap_2().child(muted(k).flex_none()).child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_right()
                    .text_size(px(12.5))
                    .text_color(rgb(color))
                    .child(v),
            )
        };
        let attempt_str = if art.max_attempt > 1 {
            let tag = if art.approved {
                "Approved"
            } else if art.superseded {
                "Superseded"
            } else {
                "Final"
            };
            format!("{} of {} ({tag})", art.attempt, art.max_attempt)
        } else if art.approved {
            "1 (Approved)".into()
        } else {
            art.attempt.to_string()
        };
        let attempt_color = if art.approved {
            GREEN
        } else if art.superseded {
            GOLD
        } else {
            TEXT
        };
        let size_str = match (
            cached.as_ref().and_then(|im| image_dimensions(im)),
            art.size_bytes > 0,
        ) {
            (Some((w, h)), true) => format!("{w} × {h} px  ·  {}", format_bytes(art.size_bytes)),
            (Some((w, h)), false) => format!("{w} × {h} px"),
            (None, true) => format_bytes(art.size_bytes),
            (None, false) => art.format_short().into(),
        };

        let ws_step = ws.clone();
        let node_id_jump = art.node_id.clone();
        inner = inner
            .child(div().h(px(1.)).bg(rgb(hig::LINE)).my_1())
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(MUTED))
                    .child("DETAILS"),
            )
            .child(detail_row("File", art.filename.clone(), TEXT))
            .child(
                row()
                    .gap_2()
                    .child(muted("Produced by").flex_none())
                    .child(div().flex_1())
                    .child(
                        Button::new("insp-jump-step")
                            .ghost()
                            .small()
                            .icon(Glyph::ArrowUpRight)
                            .label(art.step_title.clone())
                            .on_click(move |_, _, cx| {
                                let _ = ws_step.update(cx, |s, cx| {
                                    s.hub.tools.flow.node = node_id_jump.clone();
                                    s.hub.tools.flow.follow = false;
                                    s.hub.tools.flow.run_tab = Some(1);
                                    cx.notify();
                                });
                            }),
                    ),
            )
            .child(detail_row("Attempt", attempt_str, attempt_color))
            .child(detail_row(
                if art.is_image() { "Dimensions" } else { "Size" },
                size_str,
                TEXT,
            ));

        // Approval gate note (if present on this run).
        if let Some((gate_title, note)) = approval_summary(r) {
            inner = inner
                .child(div().h(px(1.)).bg(rgb(hig::LINE)).my_1())
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(MUTED))
                        .child("APPROVAL NOTE"),
                )
                .child(
                    stack()
                        .gap_1()
                        .p_3()
                        .rounded(px(8.))
                        .bg(rgb(hig::SUNKEN))
                        .border_1()
                        .border_color(rgb(hig::LINE))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(rgb(TEXT))
                                .child(format!("“{note}”")),
                        )
                        .child(muted(gate_title)),
                );
        }
    } else {
        inner = inner.child(card().child(label("No artifact selected")).child(muted(
            "Select an image or document from the gallery to inspect it.",
        )));
    }

    let panel = stack()
        .debug_selector(|| "run-artifact-inspector".into())
        .bg(rgb(hig::CHROME))
        .when(docked, |s| {
            s.w(px(340.))
                .flex_none()
                .h_full()
                .border_l_1()
                .border_color(rgb(BORDER))
        })
        .when(!docked, |s| {
            s.w_full()
                .rounded(px(12.))
                .border_1()
                .border_color(rgb(BORDER))
        });

    if docked {
        panel.child(
            div()
                .id("run-inspector-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_4()
                .child(inner.flex_shrink_0()),
        )
    } else {
        panel.p_4().child(inner)
    }
}

#[allow(clippy::too_many_arguments)]
fn render_steps_tab(
    r: &Value,
    artifacts: &[RunArtifact],
    cached_images: &HashMap<String, Arc<Image>>,
    graph_view: Option<Div>,
    docked: bool,
    inspector_hidden: bool,
    selected_node: &str,
    follow: bool,
    ws: WeakEntity<Workspace>,
    launch: LightboxLauncher,
) -> Div {
    let key = string(r, "id");
    let steps = array(r, "steps");
    let active_node = if follow || selected_node.is_empty() {
        steps
            .iter()
            .rev()
            .find(|s| s["state"] == "waiting")
            .or_else(|| steps.last())
            .map(|s| field(s, "node_id"))
            .unwrap_or("")
    } else {
        selected_node
    };

    let mut ordered = steps.iter().enumerate().rev().collect::<Vec<_>>();
    if !active_node.is_empty() {
        ordered.sort_by_key(|(_, s)| field(s, "node_id") != active_node);
    }

    let mut step_cards = stack().gap_3();
    for (i, step) in ordered {
        let id = string(step, "node_id");
        let node = array(&r["graph"], "nodes")
            .iter()
            .find(|n| n["id"] == id)
            .unwrap_or(&Value::Null);
        let is_selected = id == active_node;
        let mut c = card()
            .when(is_selected, |v| {
                v.border_color(rgb(BLUE)).child(muted("Selected step"))
            })
            .child(
                row()
                    .child(label(string(node, "title")).flex_1())
                    .child(muted(format!("Attempt {}", n(step, "attempt"))))
                    .child(status(field(step, "state"))),
            );
        let out = field(step, "output");
        if !out.is_empty() {
            c = c.child(
                div()
                    .w_full()
                    .p_2()
                    .rounded(px(8.))
                    .bg(rgb(hig::SUNKEN))
                    .text_size(px(12.5))
                    .text_color(rgb(TEXT))
                    .child(out.to_owned()),
            );
        }
        let note = field(step, "note");
        if !note.is_empty() {
            c = c.child(muted(note.to_owned()));
        }

        // Gate approval controls when waiting.
        if step["state"] == "waiting" && node["type"] == "gate" && active(r) {
            let cfg = &node["config"];
            let failed = ng_workflow_failed_gate_check(
                cfg["requires_check"].as_str().map(str::to_owned),
                steps
                    .iter()
                    .rev()
                    .map(|v| NgWorkflowStepInput {
                        node_id: string(v, "node_id"),
                        state: string(v, "state"),
                        check_result: string(v, "check_result"),
                    })
                    .collect(),
            );
            let retry = ng_workflow_can_request_changes(
                cfg["retry_from"].as_str().map(str::to_owned),
                cfg["max_attempts"].as_i64(),
                n(step, "attempt"),
            );
            c = c
                .child(label(string(cfg, "prompt")))
                .child(muted("Approve to continue this run. Reject to stop it."));
            if let Some(max) = cfg["max_attempts"].as_i64() {
                c = c.child(muted(format!(
                    "{} of {max} attempts · Request changes returns to {}",
                    n(step, "attempt"),
                    field(cfg, "retry_from")
                )));
            }
            if let Some(check) = &failed {
                c = c.child(muted(format!("Check {check} has not passed.")).text_color(rgb(GOLD)));
            }
            let mut actions = row().flex_wrap().gap_2();
            for (verb, name) in [
                ("approve", "Approve"),
                ("changes", "Request changes"),
                ("reject", "Reject"),
            ] {
                let path = format!("workflow-runs/{key}/gate");
                let node_id_act = id.clone();
                let ws_act = ws.clone();
                actions = actions.child(
                    Button::new((verb, i))
                        .small()
                        .when(verb == "approve", |b| b.primary())
                        .when(verb == "reject", |b| b.danger())
                        .when(verb == "changes", |b| b.outline())
                        .label(name)
                        .disabled(
                            (verb == "approve" && failed.is_some())
                                || (verb == "changes" && !retry),
                        )
                        .on_click(move |_, w, cx| {
                            let (path, node_id_act) = (path.clone(), node_id_act.clone());
                            let _ = ws_act.update(cx, |s, cx| {
                                s.form(
                                    name,
                                    "Confirm",
                                    vec![area("Note", "")],
                                    w,
                                    cx,
                                    move |s, v, w, cx| {
                                        if verb == "changes" {
                                            required(&v["Note"])?;
                                        }
                                        s.hub_write(
                                            Method::POST,
                                            path.clone(),
                                            Some(json!({
                                                "node_id": node_id_act,
                                                "decision": verb,
                                                "note": v["Note"]
                                            })),
                                            w,
                                            cx,
                                        );
                                        Ok(())
                                    },
                                );
                            });
                        }),
                );
            }
            c = c.child(actions);
        }

        // Auto-loaded clickable thumbnails for any images produced or carried by this step!
        let step_imgs: Vec<(usize, &RunArtifact)> = array(step, "images")
            .iter()
            .filter_map(|im| {
                let img_id = field(im, "id");
                let target_id = format!("img:{img_id}");
                artifacts
                    .iter()
                    .enumerate()
                    .find(|(_, a)| a.id == target_id)
            })
            .collect();
        if !step_imgs.is_empty() {
            let mut thumbs = div().w_full().flex().flex_wrap().gap_2();
            for (art_idx, art) in step_imgs {
                let cached = art
                    .preview_path()
                    .and_then(|p| cached_images.get(p).cloned());
                thumbs = thumbs.child(
                    div()
                        .id(("step-img-thumb", i * 100 + art_idx))
                        .debug_selector(move || format!("step-img-thumb-{art_idx}"))
                        .w_full()
                        .h(px(164.))
                        .rounded(px(8.))
                        .bg(rgb(hig::SUNKEN))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .overflow_hidden()
                        .p_2()
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_click(launch.open(art_idx, false))
                        .map(|b| {
                            if let Some(im) = cached {
                                b.child(img(im).size_full().object_fit(ObjectFit::Contain))
                            } else {
                                b.child(muted(format!("Loading {}…", art.filename)))
                            }
                        }),
                );
            }
            c = c.child(thumbs);
        }

        step_cards = step_cards.child(c);
    }

    let inspector = if inspector_hidden {
        None
    } else {
        let panel = stack()
            .debug_selector(|| "run-steps-inspector".into())
            .bg(rgb(hig::CHROME))
            .when(docked, |s| {
                s.w(px(360.))
                    .flex_none()
                    .h_full()
                    .border_l_1()
                    .border_color(rgb(BORDER))
            })
            .when(!docked, |s| {
                s.w_full()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(rgb(BORDER))
            });
        Some(if docked {
            panel.child(
                div()
                    .id("run-steps-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_4()
                    .child(step_cards.flex_shrink_0()),
            )
        } else {
            panel.p_4().child(step_cards)
        })
    };

    let canvas_area = div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .p_4()
        .flex()
        .flex_col()
        .children(graph_view);

    if docked {
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .child(canvas_area)
            .children(inspector)
    } else {
        div().flex_1().min_h_0().w_full().flex().flex_col().child(
            div()
                .id("run-steps-narrow")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .child(stack().gap_4().child(canvas_area).children(inspector)),
        )
    }
}

fn render_input_tab(r: &Value, run_input: &str) -> Div {
    let input_copy = run_input.to_owned();
    div().flex_1().min_h_0().w_full().flex().flex_col().child(
        div()
            .id("run-input-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .p_5()
            .child(
                stack()
                    .max_w(px(780.))
                    .gap_3()
                    .child(
                        row().child(label("Workflow input").flex_1()).child(
                            Button::new("run-copy-input")
                                .small()
                                .outline()
                                .icon(Glyph::Copy)
                                .label("Copy input")
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        input_copy.clone(),
                                    ));
                                }),
                        ),
                    )
                    .child(
                        div()
                            .w_full()
                            .p_4()
                            .rounded(px(10.))
                            .bg(rgb(hig::SUNKEN))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .text_size(px(13.5))
                            .text_color(rgb(TEXT))
                            .child(if run_input.is_empty() {
                                "No input provided.".to_owned()
                            } else {
                                run_input.to_owned()
                            }),
                    )
                    .child(muted(format!(
                        "Run ID: {}  ·  Version v{}  ·  Started {}",
                        field(r, "id"),
                        n(r, "version"),
                        field(r, "created_at")
                    ))),
            ),
    )
}
