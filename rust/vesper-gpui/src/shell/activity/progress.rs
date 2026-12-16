//! Cards derived from lifecycle events. Fold each delta once, never in render.
use super::*;
use vesper_client_chat::chat::pr_gate_pipeline::{
    CcChatPrGatePipeline, cc_chat_pr_gate_pipeline_from_live,
};
use vesper_client_store::turn_activity::{
    events::TaRunEvent,
    fold::{TaRunnerNotice, TaRunnerNoticeTone, fold_turn_activity},
};

pub(super) fn relevant(p: &Value) -> bool {
    matches!(
        p["state"].as_str(),
        Some(
            "pr_gates"
                | "context_recalled"
                | "services_ready"
                | "services_recovered"
                | "services_failed"
                | "services_skipped"
                | "docker_unavailable"
        )
    )
}

#[derive(Default)]
pub(super) struct TurnCards {
    pipeline: Option<(String, CcChatPrGatePipeline)>,
    notices: Vec<TaRunnerNotice>,
    recall: Vec<String>,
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
    pub fn ingest(&mut self, e: &Value, seq: u64) {
        let event = TaRunEvent {
            seq: seq as i64,
            event_type: "lifecycle".into(),
            at: e["at"].as_str().unwrap_or_default().into(),
            payload_json: e["payload"].to_string(),
        };
        let data = fold_turn_activity(
            &[event],
            None,
            None,
            jiff::Timestamp::now().as_second() as f64,
        );
        if let Some(g) = data.pr_gate_staging.or(data.pr_gate_live) {
            let heading = format!(
                "PR gates · {} · {} passed · {} failed",
                g.status, g.passed_count, g.failed_count
            );
            self.pipeline = Some((heading, cc_chat_pr_gate_pipeline_from_live(g)));
        }
        if let Some(r) = data.recalled_context {
            self.recall = r
                .items
                .into_iter()
                .map(|i| i.title)
                .filter(|t| !t.is_empty())
                .collect();
        }
        for notice in data.runner_notices {
            self.notices.retain(|n| n.id != notice.id);
            self.notices.push(notice);
        }
    }
    pub fn view(&self, live: bool) -> Div {
        let mut cards = div().flex().flex_col().min_w_0();
        if let Some((title, checks)) = &self.pipeline {
            let mut panel =
                frame().child(div().font_weight(FontWeight::SEMIBOLD).child(title.clone()));
            for check in &checks.rows {
                let mut row = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().truncate().child(check.name.clone()));
                for cell in [check.self_check.as_ref(), check.staging.as_ref()]
                    .into_iter()
                    .flatten()
                {
                    let color = if cell.is_error {
                        style::RED
                    } else if cell.is_deferred {
                        style::ORANGE
                    } else {
                        style::BLUE
                    };
                    row = row.child(div().text_color(rgb(color)).child(cell.label.clone()))
                }
                panel = panel.child(row);
            }
            if let Some(reason) = &checks.miss_reason {
                panel = panel.child(reason.clone())
            }
            cards = cards.child(panel);
        }
        for n in &self.notices {
            let color = match n.tone {
                TaRunnerNoticeTone::Positive => style::GREEN,
                TaRunnerNoticeTone::Info => style::BLUE,
                TaRunnerNoticeTone::Warning => style::ORANGE,
                TaRunnerNoticeTone::Danger => style::RED,
            };
            cards = cards.child(
                frame()
                    .child(div().text_color(rgb(color)).child(n.title.clone()))
                    .children(n.detail.clone()),
            );
        }
        if live && !self.recall.is_empty() {
            cards = cards.child(
                frame()
                    .child(
                        div()
                            .text_color(rgb(style::VIOLET))
                            .child("Recalled context"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .flex_wrap()
                            .children(self.recall.iter().map(|label| {
                                div()
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .bg(rgb(BG))
                                    .child(label.clone())
                            })),
                    ),
            );
        }
        cards
    }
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
    assert_eq!(cards.notices.len(), 1);
    assert_eq!(cards.pipeline.as_ref().unwrap().1.rows[0].name, "Compile");
}
