use super::*;
use controls::{
    State, caption, card_box, card_footer, card_heading, card_line, card_pill, card_row, chip,
};
use gpui_component::checkbox::Checkbox;
use serde_json::json;
use vesper_client_chat::chat::cards::{
    cc_chat_research_plan_length_raw, cc_chat_research_plan_tone_raw,
};
use vesper_client_markdown::{MdBlock, parse_markdown};

const MINUTES: u64 = 15;
const SOURCES: u64 = 30;

pub(in crate::shell::rich) fn research(
    base: Div,
    plan: &cards::RbResearchPlanCard,
    state: &Entity<State>,
    s: &State,
    reply: Option<&Reply>,
    cx: &App,
) -> Div {
    let target = reply.and_then(|reply| {
        let owner = reply.owner.upgrade()?;
        let ws = owner.read(cx);
        let doc = reply.current(ws)?;
        let message = reply.message.as_ref()?;
        let chat = doc.existing.as_ref()?;
        let blocked = doc.archived || doc.mutating || ws.client.is_none();
        let started = doc.jobs.iter().find(|job| job["message_id"] == *message);
        Some((reply, chat, message, ws.account.epoch, blocked, started))
    });
    let job = target.as_ref().and_then(|(_, _, _, _, _, job)| *job);
    let tone = job
        .and_then(|job| job["report_tone"].as_str().map(str::to_owned))
        .or_else(|| plan.tone.map(cc_chat_research_plan_tone_raw));
    let detail = match tone.as_deref() {
        Some("report") => "Research plan · Report",
        Some("explainer") => "Research plan · Explainer",
        Some("essay") => "Research plan · Essay",
        Some("academic") => "Research plan · Academic",
        Some("news") => "Research plan · News",
        _ => "Research plan",
    };
    let length = job
        .and_then(|job| job["report_length"].as_str().map(str::to_owned))
        .or_else(|| plan.length.map(cc_chat_research_plan_length_raw));
    let length = match length.as_deref() {
        Some("brief") => Some("Concise"),
        Some("standard") => Some("Standard"),
        Some("detailed") => Some("Detailed"),
        Some("in_depth") => Some("In-depth"),
        _ => None,
    };
    let reviewing = s.expanded.unwrap_or(false) && job.is_none();
    let total = plan.questions.len();
    let selected = plan
        .questions
        .iter()
        .enumerate()
        .filter(|(i, _)| !s.toggled.contains(i))
        .map(|(_, q)| q)
        .collect::<Vec<_>>();
    let tasks = job.and_then(|job| job["tasks"].as_array());
    let started_questions = tasks.map(|tasks| task_selection(plan, tasks));
    let included = tasks.map_or(selected.len(), Vec::len);
    let minutes = job
        .and_then(|job| job["max_minutes"].as_u64())
        .unwrap_or(MINUTES);
    let sources = job
        .and_then(|job| job["max_sources"].as_u64())
        .unwrap_or(SOURCES);
    let title = job
        .and_then(|job| job["title"].as_str())
        .unwrap_or(&plan.title);
    let mut base = base.child(
        card_row()
            .child(card_heading(title.to_owned(), detail.into()))
            .children(length.map(|label| card_pill(label, hig::VIOLET))),
    );
    let questions = plan.questions.iter().enumerate().map(|(i, q)| {
        let state = state.clone();
        let checked = started_questions
            .as_ref()
            .map_or(!s.toggled.contains(&i), |questions| questions[i]);
        card_line()
            .when(i + 1 == total, |row| row.border_b_0())
            .child(
                Checkbox::new(("research-question", i))
                    .accessibility_label(q.question.clone())
                    .checked(checked)
                    .disabled(reviewing || job.is_some())
                    .on_change(move |checked, _, cx| {
                        cx.stop_propagation();
                        state.update(cx, |s, cx| {
                            if s.expanded == Some(true) {
                                return;
                            }
                            if *checked {
                                s.toggled.remove(&i);
                            } else {
                                s.toggled.insert(i);
                            }
                            cx.notify();
                        });
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(120.))
                    .text_size(px(13.))
                    .child(q.question.clone()),
            )
    });
    base = base
        .child(
            div()
                .flex()
                .flex_col()
                .child(card_line().child(caption("QUESTIONS TO INVESTIGATE", MUTED)))
                .children(questions),
        )
        .child(
            card_box().child(
                card_row()
                    .justify_between()
                    .child(
                        div().child(muted("Scope".into())).child(
                            div()
                                .text_size(px(16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("{included} of {total} questions")),
                        ),
                    )
                    .child(
                        div()
                            .child(muted(format!("{minutes} min limit")))
                            .child(muted(format!("{sources} sources max."))),
                    ),
            ),
        );
    if let Some(job) = job {
        let status = job["state"].as_str().unwrap_or_default().replace('_', " ");
        return base.child(
            card_footer()
                .child(muted(format!("Research · {status}")))
                .children(
                    job["error"]
                        .as_str()
                        .map(|error| muted(error.to_owned()).text_color(rgb(hig::RED))),
                ),
        );
    }
    let review = chip(
        "research-review",
        if reviewing {
            "Back to plan"
        } else {
            "Review request"
        },
        !reviewing,
        state,
        move |s| s.expanded = Some(!reviewing),
    )
    .disabled(selected.is_empty());
    base.child(card_footer().child(review).when(reviewing, |footer| {
        let launch = Button::new("research-start")
            .small()
            .primary()
            .label("Start research");
        footer
            .child(match target {
                Some((reply, chat, message, epoch, blocked, _)) if !selected.is_empty() => {
                    let reply = reply.clone();
                    let plan = plan.clone();
                    let chat = chat.clone();
                    let message = message.clone();
                    let state = state.clone();
                    let reviewed_selection = s.toggled.clone();
                    let data = scoped_payload(&message, &plan, selected.iter().copied());
                    let path = format!("/api/v1/chats/{chat}/research");
                    launch.disabled(blocked).on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        let _ = reply.owner.update(cx, |ws, cx| {
                            let Some(d) = reply.current(ws) else { return };
                            let view = state.read(cx);
                            if ws.account.epoch != epoch
                                || ws.client.is_none()
                                || d.existing.as_ref() != Some(&chat)
                                || d.archived
                                || d.mutating
                                || view.expanded != Some(true)
                                || view.toggled != reviewed_selection
                                || d.jobs.iter().any(|job| job["message_id"] == message)
                            {
                                return;
                            }
                            let Some(m) = d.items.iter().find(|m| m.id == message && m.role == "assistant") else {
                                return;
                            };
                            let page = ws.visible_chat();
                            if !is_only_plan(&m.body_md, &plan) {
                                ws.pages[page].notice =
                                    Some("The reviewed research plan no longer matches this reply, or the reply has more than one plan.".into());
                                cx.notify();
                                return;
                            }
                            ws.update_research(page, path.clone(), Some(data.clone()), w, cx);
                        });
                    })
                }
                _ => launch.disabled(true),
            })
            .child(
                card_box()
                    .w_full()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Request preview"),
                    )
                    .children(selected.iter().map(|q| div().child(q.question.clone()))),
            )
    }))
}

fn is_only_plan(body: &str, expected: &cards::RbResearchPlanCard) -> bool {
    let mut plans = parse_markdown(body.to_owned(), true, vec![])
        .blocks
        .into_iter()
        .filter_map(|block| match block {
            MdBlock::Code { info, code }
                if info
                    .split_whitespace()
                    .next()
                    .is_some_and(|kind| kind.eq_ignore_ascii_case("research-plan")) =>
            {
                Some(code)
            }
            _ => None,
        });
    plans
        .next()
        .and_then(cards::parse_rb_research_plan)
        .as_ref()
        == Some(expected)
        && plans.next().is_none()
}

fn task_selection(plan: &cards::RbResearchPlanCard, tasks: &[Value]) -> Vec<bool> {
    let mut unmatched = tasks.iter().collect::<Vec<_>>();
    plan.questions
        .iter()
        .map(|q| {
            let Some(index) = unmatched.iter().position(|task| {
                task["question"] == q.question.trim() && task["label"] == q.label.trim()
            }) else {
                return false;
            };
            unmatched.swap_remove(index);
            true
        })
        .collect()
}

fn scoped_payload<'a>(
    message: &str,
    plan: &cards::RbResearchPlanCard,
    selected: impl Iterator<Item = &'a cards::RbResearchPlanQuestion>,
) -> Value {
    let questions: Vec<_> = selected
        .map(|q| json!({"label":q.label,"question":q.question}))
        .collect();
    let mut payload = json!({
        "message_id":message, "title":plan.title, "questions":questions,
        "max_minutes":MINUTES,"max_sources":SOURCES
    });
    if let Some(length) = plan.length {
        payload["report_length"] = json!(cc_chat_research_plan_length_raw(length));
    }
    if let Some(tone) = plan.tone {
        payload["report_tone"] = json!(cc_chat_research_plan_tone_raw(tone));
    }
    payload
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn research_sends_only_selected_questions_and_validates_unambiguous_source() {
        let raw = "Format tests\nlength: brief\ntone: report\n- Color | How wide?\n- Decoding | How fast?";
        let plan = cards::parse_rb_research_plan(raw.into()).unwrap();
        let payload = scoped_payload("message", &plan, plan.questions.iter().skip(1));
        assert_eq!(
            payload["questions"],
            json!([{"label":"Decoding","question":"How fast?"}])
        );
        assert_eq!(payload["report_length"], "brief");
        assert_eq!(payload["report_tone"], "report");
        assert_eq!(payload["message_id"], "message");
        assert_eq!(payload["max_minutes"], 15);
        assert_eq!(payload["max_sources"], 30);
        let fence = format!("```research-plan title\n{raw}\n```\n");
        assert!(is_only_plan(&fence, &plan));
        assert!(!is_only_plan(&fence.repeat(2), &plan));
        assert!(!is_only_plan(
            &fence.replace("How fast?", "How small?"),
            &plan
        ));
        assert!(!is_only_plan(
            &format!("{fence}\n```research-plan\nIncomplete\n```"),
            &plan
        ));
    }

    #[test]
    fn research_marks_only_questions_in_the_returned_job_tasks() {
        let plan = cards::parse_rb_research_plan(
            "Format tests\n- Color | How wide?\n- Decoding | How fast?\n- Decoding | How fast?"
                .into(),
        )
        .unwrap();
        let tasks = [json!({
            "label": "Decoding", "question": "How fast?", "state": "queued",
            "sources_read": 0, "findings": 0
        })];
        assert_eq!(task_selection(&plan, &tasks), [false, true, false]);
    }
}
