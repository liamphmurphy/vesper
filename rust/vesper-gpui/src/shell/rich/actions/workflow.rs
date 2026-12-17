use super::*;
use controls::{card_box, card_footer, card_heading, card_line, card_pill, card_row};
use gpui_kit_assets::IconName as Glyph;
use serde_json::json;
use std::collections::HashSet;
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
    requested_images: HashSet<String>,
    confirming: bool,
    starting: bool,
    poll_scheduled: bool,
    error: Option<&'static str>,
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
    let subtitle = match nodes.len() {
        0 if published => format!(
            "Published version {}",
            definition.map_or(0, |d| d["published_version"].as_i64().unwrap_or(0))
        ),
        0 => value.workflow_id.clone(),
        1 => "1 step".into(),
        n => format!("{n} steps"),
    };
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
        None if snapshot.confirming => ("Review input", hig::ORANGE),
        None if reply_used => ("Reply already used", MUTED),
        None if snapshot.requests != 0 => ("Loading…", MUTED),
        None if published && snapshot.runs_checked => ("Ready", hig::BLUE),
        None if definition.is_some() && !published => ("Unpublished", hig::ORANGE),
        None => ("Workflow details", MUTED),
    };
    let mut base = base.child(
        card_row()
            .child(card_heading(name.to_owned(), subtitle))
            .child(card_pill(status.to_owned(), color)),
    );
    if let (Some(run), Some((target, _))) = (run, &binding) {
        let paths = image_paths(run);
        if !paths.is_empty() {
            base = base.child(
                div().flex().w_full().gap(px(4.)).children(
                    paths
                        .into_iter()
                        .enumerate()
                        .map(|(i, path)| thumbnail(path, target, &state, &snapshot, i, w, cx)),
                ),
            );
        }
    }
    let editor = w.use_keyed_state(("workflow-confirm-input", key), cx, |w, cx| {
        TextareaState::new(w, cx)
            .rows(3)
            .default_value(value.input.clone())
    });
    base = base.child(if snapshot.confirming && run.is_none() {
        card_box().child(muted("Workflow input".into())).child(
            Textarea::new(&editor)
                .aria_label("Workflow input")
                .readonly(snapshot.starting),
        )
    } else {
        let input = run
            .and_then(|r| r["input"].as_str())
            .unwrap_or(&value.input);
        card_line()
            .when(nodes.is_empty(), |row| row.border_b_0())
            .child(nested(input.to_owned()))
    });
    base = base.children(nodes.iter().enumerate().map(|(i, node)| {
        let step = run.and_then(|r| latest_step(r, node));
        let state = step.and_then(|s| s["state"].as_str());
        let label = match (node["type"].as_str(), state) {
            (Some("gate"), Some("waiting")) => "Needs approval",
            (Some("gate"), None) => "Human approval",
            (_, Some("done")) | (_, None) => "",
            (_, Some(state)) => state,
        };
        card_line()
            .when(i + 1 == nodes.len(), |row| row.border_b_0())
            .child(
                div()
                    .size(px(19.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .text_size(px(11.))
                    .when(state == Some("done"), |tick| {
                        tick.bg(rgb(hig::GREEN).opacity(0.22)).child(style::icon(
                            Glyph::Check,
                            hig::GREEN,
                            13.,
                        ))
                    })
                    .when(state != Some("done"), |tick| {
                        tick.child((i + 1).to_string())
                    }),
            )
            .child(
                div().flex_1().min_w(px(100.)).child(
                    node["title"]
                        .as_str()
                        .filter(|v| !v.is_empty())
                        .or_else(|| node["id"].as_str())
                        .unwrap_or_default()
                        .to_owned(),
                ),
            )
            .when(!label.is_empty(), |row| row.child(muted(label.to_owned())))
    }));
    if let Some(error) = run
        .and_then(|v| v["error"].as_str().filter(|v| !v.is_empty()))
        .or(snapshot.error)
    {
        base = base.child(muted(error.to_owned()).text_color(rgb(hig::RED)));
    }
    if let Some((target, blocked)) = binding {
        let primary = if let Some(id) = run.and_then(|r| r["id"].as_str()).filter(|id| path_id(id))
        {
            let path = format!("/workflow-runs/{id}");
            let reply = target.reply.clone();
            let epoch = target.epoch;
            Button::new("workflow-open")
                .primary()
                .small()
                .label(if run.is_some_and(waiting_for_gate) {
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
        } else if snapshot.confirming {
            let disabled = blocked
                || !can_start(&snapshot)
                || validated_input(editor.read(cx).value().as_ref()).is_none();
            let state = state.clone();
            let target = target.clone();
            let editor = editor.clone();
            Button::new("workflow-start")
                .primary()
                .small()
                .label("Start run")
                .disabled(disabled)
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    start(&target, &state, &editor, w, cx);
                })
        } else {
            let disabled = blocked || !can_start(&snapshot);
            let state = state.clone();
            Button::new("workflow-review")
                .primary()
                .small()
                .label("Review input")
                .disabled(disabled)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    state.update(cx, |s, cx| {
                        if can_start(s) {
                            s.confirming = true;
                            cx.notify();
                        }
                    });
                })
        };
        let refreshing = snapshot.requests != 0 || snapshot.starting;
        let confirming = snapshot.confirming;
        let cancel_state = state.clone();
        let initial_input = value.input.clone();
        let fetch_state = state.clone();
        base = base.child(
            card_footer()
                .child(primary)
                .when(confirming, |row| {
                    row.child(
                        Button::new("workflow-cancel")
                            .small()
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
                                    s.confirming = false;
                                    s.error = None;
                                    cx.notify();
                                });
                            }),
                    )
                })
                .when(!confirming || !can_start(&snapshot), |row| {
                    row.child(
                        Button::new("workflow-refresh")
                            .small()
                            .outline()
                            .icon(Glyph::RotateCcw)
                            .accessibility_label("Refresh workflow")
                            .tooltip("Refresh workflow")
                            .disabled(refreshing)
                            .on_click(move |_, w, cx| {
                                cx.stop_propagation();
                                fetch(&target, &fetch_state, true, w, cx);
                            }),
                    )
                }),
        );
    }
    base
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
                                s.confirming = false;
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
        if !view.confirming || !can_start(view) || !target.is_current(ws) {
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
                            s.confirming = false;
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

fn image_paths(run: &Value) -> Vec<String> {
    let Some(id) = run["id"].as_str().filter(|id| path_id(id)) else {
        return Vec::new();
    };
    run["images"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|image| {
            let image_id = image["id"].as_str().filter(|id| path_id(id))?;
            Some(format!(
                "/api/v1/workflow-runs/{id}/images/{image_id}/content"
            ))
        })
        .take(3)
        .collect()
}

fn thumbnail(
    path: String,
    target: &Target,
    state: &Entity<ViewState>,
    snapshot: &ViewState,
    i: usize,
    w: &mut Window,
    cx: &mut App,
) -> Div {
    let tile = div()
        .h(px(95.))
        .min_w_0()
        .flex_1()
        .rounded(px(11.))
        .overflow_hidden()
        .bg(rgb(hig::SUNKEN))
        .flex()
        .items_center()
        .justify_center();
    let Some(owner) = target.reply.owner.upgrade() else {
        return tile;
    };
    let image = owner.read(cx).media.picture(&path);
    if let Ok(Some(image)) = &image {
        return tile.child(img(image.clone()).size_full().object_fit(ObjectFit::Cover));
    }
    let auto_load = matches!(image, Ok(None)) && !snapshot.requested_images.contains(&path);
    if auto_load {
        let target = target.clone();
        let preview_path = path.clone();
        let state = state.downgrade();
        w.defer(cx, move |w, cx| {
            let Some(state) = state.upgrade() else { return };
            let _ = target.reply.owner.update(cx, |ws, cx| {
                if !target.is_current(ws) || !matches!(ws.media.picture(&preview_path), Ok(None)) {
                    return;
                }
                ws.load_preview(preview_path.clone(), w, cx);
                // The shared preview cache may be at its in-flight limit. Try
                // again on its next repaint if it could not queue this path.
                if !matches!(ws.media.picture(&preview_path), Ok(None)) {
                    state.update(cx, |s, _| {
                        s.requested_images.insert(preview_path);
                    });
                }
            });
        });
    }
    if auto_load || matches!(image, Err("Loading image…")) {
        return tile.child(muted("Loading…".into()));
    }
    let label = if image.is_ok() {
        "Load image"
    } else {
        "Retry image"
    };
    let button = Button::new(("workflow-image", i)).small().label(label);
    let target = target.clone();
    tile.child(button.on_click(move |_, w, cx| {
        cx.stop_propagation();
        let _ = target.reply.owner.update(cx, |ws, cx| {
            if target.is_current(ws) {
                ws.load_preview(path.clone(), w, cx);
            }
        });
    }))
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
    fn workflow_thumbnails_use_top_level_server_image_ids_and_cap_the_strip() {
        let run = json!({
            "id": "run",
            "images": [{"id": "../bad"}, {"id": "one"}, {"id": "two"}, {"id": "three"}, {"id": "four"}],
            "steps": [{"images": [{"id": "also-carried-by-a-step"}]}]
        });
        assert_eq!(
            image_paths(&run),
            [
                "/api/v1/workflow-runs/run/images/one/content",
                "/api/v1/workflow-runs/run/images/two/content",
                "/api/v1/workflow-runs/run/images/three/content",
            ]
        );
        assert!(image_paths(&json!({"id": "run"})).is_empty());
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
}
