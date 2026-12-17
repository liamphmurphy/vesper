//! Cards derived from lifecycle events. Fold each delta once, never in render.
use super::*;
use vesper_client_store::turn_activity::{
    events::TaRunEvent,
    fold::{TaRunnerNotice, TaRunnerNoticeTone, fold_turn_activity},
};

// Filter infrastructure noise only on the chat path. Keep other test services
// visible and leave the original event intact for diagnostics.
pub(super) fn chat_payload(p: &Value) -> Option<String> {
    match p["state"].as_str()? {
        "pr_gates" | "context_recalled" | "docker_unavailable" => Some(p.to_string()),
        "services_ready" | "services_recovered" | "services_failed" | "services_skipped" => {
            let is_postgres = |s: &str| {
                s.trim().eq_ignore_ascii_case("postgres")
                    || s.trim().eq_ignore_ascii_case("postgresql")
            };
            let mut payload = p.clone();
            if let Some(services) = payload["services"].as_array_mut() {
                let len = services.len();
                services.retain(|v| !v.as_str().is_some_and(is_postgres));
                if len > 0 && services.is_empty() {
                    return None;
                }
            } else if p["service"].as_str().is_some_and(is_postgres) {
                return None;
            }
            Some(payload.to_string())
        }
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct TurnCards {
    pub gate: Option<gates::Gate>,
    pub memory: Vec<vesper_client_store::turn_activity::TaMemoryDiff>,
    notices: Vec<TaRunnerNotice>,
    recall: Vec<vesper_client_store::turn_activity::TaRecalledContextItem>,
    saving: bool,
    feedback: Option<String>,
}

fn frame() -> Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap_1()
        .my_1()
        .rounded_lg()
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER))
        .p_2()
        .text_xs()
}

impl TurnCards {
    pub fn ingest(&mut self, e: &Value, seq: u64, payload_json: String) {
        let event = TaRunEvent {
            seq: seq as i64,
            event_type: "lifecycle".into(),
            at: e["at"].as_str().unwrap_or_default().into(),
            payload_json,
        };
        let data = fold_turn_activity(
            &[event],
            None,
            None,
            jiff::Timestamp::now().as_second() as f64,
        );
        if let Some(g) = data.pr_gate_staging.or(data.pr_gate_live) {
            self.gate = Some(gates::Gate::event(g, self.gate.take()));
        }
        if let Some(r) = data.recalled_context {
            self.recall = r.items;
        }
        for notice in data.runner_notices {
            self.notices.retain(|n| n.id != notice.id);
            self.notices.push(notice);
        }
    }
    pub fn recall_view(
        &self,
        i: usize,
        run: &str,
        seq: u64,
        still: bool,
        inline: bool,
        cx: &Context<Workspace>,
    ) -> Option<Div> {
        if self.recall.is_empty() {
            return None;
        }
        let run = run.to_string();
        let view = cx.weak_entity();
        let count = self.recall.len();
        Some(
            div()
                .flex()
                .when(!inline, |d| d.my_1())
                .child(bubble::Sources {
                    citation: None,
                    numbers: vec![],
                    id: format!("recall-{run}-{seq}"),
                    title: "Recalled context",
                    label: Some(format!("{count} recalled")),
                    inline,
                    count,
                    still,
                    badges: self
                        .recall
                        .iter()
                        .take(3)
                        .map(|r| bubble::identity(&r.kind).0)
                        .collect(),
                    rows: move |state, w, cx| recall_rows(view, i, run, seq, state, w, cx),
                }),
        )
    }
    pub fn view(
        &self,
        i: usize,
        run: &str,
        seq: u64,
        still: bool,
        include_recall: bool,
        cx: &Context<Workspace>,
    ) -> Div {
        let mut cards = div().flex().flex_col().min_w_0();
        for n in &self.notices {
            let color = match n.tone {
                TaRunnerNoticeTone::Positive => style::GREEN,
                TaRunnerNoticeTone::Info => style::BLUE,
                TaRunnerNoticeTone::Warning => style::ORANGE,
                TaRunnerNoticeTone::Danger => style::RED,
            };
            cards = cards.child(
                style::chat_panel()
                    .my_1()
                    .child(style::card_header(
                        gpui_kit_assets::IconName::CircleAlert,
                        color,
                        n.title.clone(),
                        "",
                    ))
                    .pl_3()
                    .pb_2()
                    .children(n.detail.clone()),
            );
        }
        for diff in &self.memory {
            let d = diff.clone();
            let key = format!("{run}-{seq}-{}", diff.id);
            cards = cards.child(
                frame()
                    .child(style::card_header(
                        gpui_kit_assets::IconName::Sparkles,
                        style::VIOLET,
                        "Memory",
                        format!("{:?}", diff.action),
                    ))
                    .child(diff.title.clone())
                    .child(
                        Button::new(key.clone())
                            .small()
                            .label("Review change…")
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.review_memory(i, key.clone(), d.clone(), w, cx)
                            })),
                    ),
            );
        }
        if include_recall {
            cards = cards.children(self.recall_view(i, run, seq, still, false, cx));
        }
        cards
    }
}

fn recall_rows(
    view: WeakEntity<Workspace>,
    i: usize,
    run: String,
    seq: u64,
    state: Entity<gpui_base::PopoverState>,
    w: &mut Window,
    cx: &mut App,
) -> Div {
    let expanded = w.use_keyed_state(format!("recall-menu-{run}-{seq}"), cx, |_, _| None::<usize>);
    let Some(view) = view.upgrade() else {
        return div();
    };
    let Some(doc) = view.read(cx).pages.get(i) else {
        return div();
    };
    let Some(cards) = doc.activity.runs.get(&run).and_then(|r| r.cards.get(&seq)) else {
        return div();
    };
    let chat = doc.existing.as_deref();
    let mut detail = div().flex().flex_col().gap_2().p_1();
    for (j, item) in cards.recall.iter().enumerate() {
        let id = &item.id;
        if !valid(id) {
            continue;
        }
        let href = match item.kind.as_str() {
            "page" => format!("/knowledge/{id}"),
            "chat" => format!("/chat/{id}"),
            "library" => format!("/library/{id}"),
            "memory" => format!("/settings/memory?id={id}"),
            _ => continue,
        };
        let popup = state.clone();
        let (_, _, name) = bubble::identity(&item.kind);
        let mut row = div()
            .flex()
            .items_center()
            .rounded(px(10.))
            .hover(|v| v.bg(rgb(style::HOVER)))
            .child(
                Button::new(("source", j))
                    .small()
                    .ghost()
                    .flex_1()
                    .min_w_0()
                    .h(px(66.))
                    .justify_start()
                    .tooltip(item.snippet.clone())
                    .accessibility_label(format!("{name} · {}", item.title))
                    .child(bubble::thumbnail(&item.kind, None))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(bubble::title(item.title.clone()))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .truncate()
                                    .child(format!("{name} · {}", item.snippet)),
                            ),
                    )
                    .on_click(w.listener_for(&view, move |s, _, w, cx| {
                        bubble::dismiss(&popup, w, cx);
                        s.hub_open(&href, w, cx)
                    })),
            );
        let Some(chat) = chat.filter(|s| valid(s)) else {
            detail = detail.child(row);
            continue;
        };
        let menu = expanded.clone();
        row = row.child(bubble::more(j).on_click(move |_, w, cx| {
            menu.update(cx, |open, _| *open = (*open != Some(j)).then_some(j));
            w.refresh();
        }));
        detail = detail.child(row);
        if *expanded.read(cx) != Some(j) {
            continue;
        }
        let mut controls = div().flex().flex_wrap().gap_1();
        for (caption, mode, local) in [
            ("Pin here", "pin", true),
            ("Mute here", "mute", true),
            ("Pin always", "pin", false),
            ("Mute always", "mute", false),
            ("Reset here", "", true),
            ("Reset globally", "", false),
        ] {
            let chat = chat.to_owned();
            let key = run.clone();
            let kind = item.kind.clone();
            let id = id.clone();
            let action = w.listener_for(&view, move |s, _, w, cx| {
                let Some(d) = s
                    .pages
                    .get_mut(i)
                    .filter(|d| d.existing.as_ref() == Some(&chat))
                else {
                    return;
                };
                let Some(c) = d
                    .activity
                    .runs
                    .get_mut(&key)
                    .and_then(|r| r.cards.get_mut(&seq))
                else {
                    return;
                };
                if c.saving {
                    return;
                }
                c.saving = true;
                c.feedback = Some("Saving…".into());
                cx.notify();
                let mut path = "/api/v1/search/context-preferences".to_string();
                let (method, body) = if mode.is_empty() {
                    path.push_str(&format!("?kind={kind}&id={id}"));
                    if local {
                        path.push_str(&format!("&chat_id={chat}"))
                    }
                    (Method::DELETE, None)
                } else {
                    let body = serde_json::json!({
                        "kind":kind, "id":id, "mode":mode,
                        "chat_id":local.then_some(&chat)
                    });
                    (Method::PUT, Some(body))
                };
                let key = key.clone();
                let chat = chat.clone();
                s.request(method, path, body, w, cx, move |s, result, _, cx| {
                    if let Some(c) = s
                        .pages
                        .get_mut(i)
                        .filter(|d| d.existing.as_ref() == Some(&chat))
                        .and_then(|d| d.activity.runs.get_mut(&key))
                        .and_then(|r| r.cards.get_mut(&seq))
                    {
                        c.saving = false;
                        c.feedback = Some(match result {
                            Ok(_) => format!("{caption} · saved"),
                            Err(e) => e.into(),
                        });
                        cx.notify()
                    }
                })
            });
            controls = controls.child(
                Button::new((caption, j))
                    .small()
                    .ghost()
                    .disabled(cards.saving)
                    .label(caption)
                    .on_click(action),
            );
        }
        detail = detail.child(controls);
    }
    detail.children(cards.feedback.clone())
}

#[cfg(target_os = "macos")]
pub(super) fn sandbox(prep: &Value, cx: &mut Context<Workspace>) -> Option<Div> {
    use ShBrSandboxPrepStage::*;
    use vesper_client_shell::bridge::stack_health::*;
    let stage = match prep["stage"].as_str()? {
        "downloading" => Downloading,
        "verifying" => Verifying,
        "warming" => Warming,
        "failed" => Failed,
        _ => return None,
    };
    let mut card = frame().max_w(px(768.)).child(
        div()
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .child(sh_br_stack_sandbox_prep_headlines(stage).card),
    );
    if stage == Failed {
        return Some(
            card.children(prep["error"].as_str().map(str::to_owned))
                .child(
                    Button::new("sandbox-logs")
                        .small()
                        .label("View logs")
                        .on_click(cx.listener(|_, _, _, cx| host::send("logs", cx))),
                ),
        );
    }
    let mut stages = div().flex().gap_3().flex_wrap();
    for (s, label) in [
        (Downloading, "Download"),
        (Verifying, "Verify SHA-256"),
        (Warming, "Start reply"),
    ] {
        stages = stages.child(
            div()
                .text_color(rgb(if s == stage { style::BLUE } else { MUTED }))
                .child(label),
        )
    }
    card = card.child(stages);
    if stage == Downloading {
        let mut detail = vec![];
        if let Some(pct) = sh_br_stack_sandbox_prep_percent(prep["fraction"].as_f64()) {
            detail.push(format!("{pct}%"))
        }
        if let Some(bytes) = sh_br_stack_sandbox_prep_bytes_summary(
            prep["downloaded"].as_i64().unwrap_or_default(),
            prep["total"].as_i64().unwrap_or_default(),
        ) {
            detail.push(bytes)
        }
        if let Some(rate) = prep["rate"].as_i64().filter(|r| *r > 0) {
            detail.push(sh_br_stack_format_rate(rate))
        }
        card = card.child(detail.join(" · "));
    }
    Some(card)
}

#[cfg(test)]
#[test]
fn lifecycle_cards_survive_without_tool_calls() {
    use serde_json::json;
    let mut r = Run::default();
    let events = json!({"turns":[{"seq":1,"started_at":"2026-01-01T00:00:00Z","status":"running"}],"events":[
    {"type":"lifecycle","seq":1,"turn_seq":1,"at":"2026-01-01T00:00:01Z","payload":{"state":"pr_gates","checks":[{"id":"build","name":"Compile","status":"running"}]}},
    {"type":"lifecycle","seq":2,"turn_seq":1,"at":"2026-01-01T00:00:02Z","payload":{"state":"services_failed","services":["postgres"],"reason":"unavailable"}}
    ]});
    r.ingest(&events);
    r.ingest(&events);
    let cards = &r.cards[&1];
    assert!(cards.notices.is_empty());
    assert_eq!(
        cards.gate.as_ref().unwrap().pipeline.rows[0].name,
        "Compile"
    );
}

impl Workspace {
    fn review_memory(
        &mut self,
        i: usize,
        key: String,
        d: vesper_client_store::turn_activity::TaMemoryDiff,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        use serde_json::json;
        use vesper_client_store::turn_activity::TaMemoryDiffAction::*;
        let doc = &self.pages[i];
        if doc.activity.reviewed_memory.contains(&key) {
            return self.show_sheet(
                hub::Sheet::new(
                    "Memory reviewed",
                    "You already edited or reversed this change.",
                ),
                w,
                cx,
            );
        }
        let id = d.memory_id.as_deref().filter(|id| valid(id));
        let prev = d.previous_title.is_some() || d.previous_summary.is_some();
        let mut sh = hub::Sheet::new(
            format!("{:?} memory · {}", d.action, d.about),
            if prev {
                format!(
                    "Previous · {}\n{}",
                    d.previous_title.as_deref().unwrap_or(&d.title),
                    d.previous_summary.as_deref().unwrap_or(&d.summary)
                )
            } else {
                format!("{}\n{}", d.title, d.summary)
            },
        );
        if let Some(id) = id
            && d.action != Forgotten
        {
            let path = format!("/api/v1/memories/{id}");
            let key = key.clone();
            sh = sh
                .line("Title", d.title.clone(), w, cx)
                .area("Summary", d.summary.clone(), w, cx)
                .action("Save edits", move |s, f, w, cx| {
                    if f[0].trim().is_empty() {
                        return Err("Enter a title.".into());
                    }
                    let key = key.clone();
                    s.sheet_request(
                        Method::PATCH,
                        path.clone(),
                        Some(json!({"title":f[0],"summary":f[1]})),
                        w,
                        cx,
                        move |s, _, _, cx| {
                            s.pages[i].activity.reviewed_memory.insert(key);
                            s.close_sheet(cx)
                        },
                    );
                    Ok(())
                });
        }
        let undo = match (d.action, id) {
            (Created, Some(id)) => Some((
                Method::DELETE,
                format!("/api/v1/memories/{id}"),
                None,
                "Undo creation · delete memory",
            )),
            (Updated, Some(id)) if prev => {
                let mut body = json!({});
                if let Some(v) = d.previous_title {
                    body["title"] = json!(v)
                }
                if let Some(v) = d.previous_summary {
                    body["summary"] = json!(v)
                }
                Some((
                    Method::PATCH,
                    format!("/api/v1/memories/{id}"),
                    Some(body),
                    "Restore previous text",
                ))
            }
            (Forgotten, _)
                if !d.title.is_empty()
                    && (d.about != "persona" || doc.extra["persona"]["id"].is_string()) =>
            {
                let mut body = json!({"title":d.title,"summary":d.summary,"type":d.memory_type.unwrap_or_default()});
                if d.about == "persona" {
                    body["persona_id"] = doc.extra["persona"]["id"].clone()
                }
                Some((
                    Method::POST,
                    "/api/v1/memories".into(),
                    Some(body),
                    "Recreate memory",
                ))
            }
            _ => None,
        };
        if let Some((method, path, body, caption)) = undo {
            sh = sh.action(caption, move |s, _, w, cx| {
                let key = key.clone();
                s.sheet_request(
                    method.clone(),
                    path.clone(),
                    body.clone(),
                    w,
                    cx,
                    move |s, _, _, cx| {
                        s.pages[i].activity.reviewed_memory.insert(key);
                        s.close_sheet(cx)
                    },
                );
                Ok(())
            })
        }
        self.show_sheet(sh, w, cx)
    }
}

#[cfg(test)]
#[test]
fn chat_omits_postgres_but_keeps_other_services() {
    use serde_json::json;
    for state in [
        "services_ready",
        "services_recovered",
        "services_failed",
        "services_skipped",
    ] {
        assert!(chat_payload(&json!({"state":state,"service":"PostgreSQL"})).is_none());
        assert!(chat_payload(&json!({"state":state,"services":["postgres"]})).is_none());
        let event = json!({"state":state,"services":["Postgres","redis"]});
        let filtered: Value = serde_json::from_str(&chat_payload(&event).unwrap()).unwrap();
        assert_eq!(filtered["services"], json!(["redis"]));
    }
    assert!(chat_payload(&json!({"state":"pr_gates","detail":"Postgres tests"})).is_some());
}
