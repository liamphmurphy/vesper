use super::*;
use serde_json::json;
use vesper_client_chat::chat::cards::{
    cc_chat_research_plan_length_raw, cc_chat_research_plan_tone_raw,
};
use vesper_client_markdown::{MdBlock, parse_markdown};
use vesper_client_rich_blocks::cards::parse_rb_research_plan;
use vesper_transport::Method;

fn payload(message: &str, body: &str) -> Option<Value> {
    if !body.contains("research-plan") {
        return None;
    }
    let mut plans = parse_markdown(body.to_owned(), true, vec![])
        .blocks
        .into_iter()
        .filter_map(|block| {
            if let MdBlock::Code { info, code } = block
                && info.trim() == "research-plan"
            {
                parse_rb_research_plan(code)
            } else {
                None
            }
        });
    let plan = plans.next()?;
    // A server job is keyed by message. Don't guess which plan was intended.
    if plans.next().is_some() {
        return None;
    }
    let questions: Vec<_> = plan
        .questions
        .iter()
        .map(|q| json!({"label":q.label,"question":q.question}))
        .collect();
    let mut data = json!({"message_id":message,"title":plan.title,"questions":questions,"max_minutes":15,"max_sources":30});
    if let Some(length) = plan.length {
        data["report_length"] = json!(cc_chat_research_plan_length_raw(length));
    }
    if let Some(tone) = plan.tone {
        data["report_tone"] = json!(cc_chat_research_plan_tone_raw(tone));
    }
    Some(data)
}

impl Workspace {
    pub(super) fn research_controls(&self, i: usize, n: usize, cx: &mut Context<Self>) -> Div {
        let d = &self.pages[i];
        let mut ui = div().w_full().max_w(px(768.)).pl(px(46.)).text_sm();
        let Some(m) = d.items.get(n).filter(|m| m.role == "assistant") else {
            return ui;
        };
        let Some(chat) = &d.existing else {
            return ui;
        };
        let blocked = d.archived || d.mutating || d.session.as_ref().is_none_or(|s| !s.ready());
        let base = format!("/api/v1/chats/{chat}/research");
        if let Some(job) = d.jobs.iter().find(|v| v["message_id"] == m.id) {
            let state = job["state"].as_str().unwrap_or_default();
            ui = ui.child(format!(
                "Research · {state} · {} sources read",
                job["sources_read"].as_u64().unwrap_or(0)
            ));
            if state == "running"
                && let Some(id) = job["id"].as_str()
            {
                for (action, label) in [("finish", "Finish early"), ("stop", "Stop without report")]
                {
                    let path = format!("{base}/{id}/{action}");
                    ui = ui.child(
                        Button::new((action, n))
                            .small()
                            .label(label)
                            .disabled(blocked)
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.update_research(i, path.clone(), None, w, cx)
                            })),
                    );
                }
            }
        } else if let Some(data) = payload(&m.id, &m.body_md) {
            ui = ui.child(
                Button::new(("start-research", n))
                    .primary()
                    .small()
                    .label("Start research · 15 min · 30 sources")
                    .disabled(blocked)
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.update_research(i, base.clone(), Some(data.clone()), w, cx)
                    })),
            );
        }
        ui
    }
    fn update_research(
        &mut self,
        i: usize,
        path: String,
        body: Option<Value>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pages[i].mutating {
            return;
        }
        self.pages[i].mutating = true;
        self.request(
            Method::POST,
            path,
            body,
            w,
            cx,
            move |this, result, w, cx| {
                let d = &mut this.pages[i];
                d.mutating = false;
                match result {
                    Ok(job) => {
                        d.jobs.retain(|v| v["id"] != job["id"]);
                        d.jobs.push(job);
                    }
                    Err(e) => d.notice = Some(e.into()),
                }
                this.refresh_context(i, w, cx);
            },
        );
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn research_is_scoped_to_an_unambiguous_plan() {
        let fence = "\x60\x60\x60research-plan\nReport\nlength: in-depth\ntone: news\n- Memory | Peak RSS\n\x60\x60\x60\n";
        let job = payload("m", fence).unwrap();
        assert_eq!(job["message_id"], "m");
        assert_eq!(job["questions"][0]["question"], "Peak RSS");
        assert_eq!(job["report_length"], "in_depth");
        assert_eq!(job["report_tone"], "news");
        assert_eq!(job["max_sources"], 30);
        assert!(payload("m", &fence.repeat(2)).is_none());
    }
}
