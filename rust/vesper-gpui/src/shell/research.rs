use super::*;
use vesper_transport::Method;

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
            let display_state = match state {
                "running" => "Running",
                "completed" | "done" => "Completed",
                "failed" | "error" => "Failed",
                "stopped" | "cancelled" => "Stopped",
                "queued" | "pending" => "Queued",
                other => other,
            };
            ui = ui.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(format!(
                        "Research · {display_state} · {} sources read",
                        job["sources_read"].as_u64().unwrap_or(0)
                    )),
            );
            if state == "running"
                && let Some(id) = job["id"].as_str()
            {
                let mut bar = div().flex().flex_wrap().items_center().gap_2().pt_1();
                for (action, label) in [("finish", "Finish early"), ("stop", "Stop without report")]
                {
                    let path = format!("{base}/{id}/{action}");
                    let btn = if action == "stop" {
                        style::danger_action((action, n), label)
                    } else {
                        Button::new((action, n)).ghost().small().label(label)
                    };
                    bar = bar.child(btn.disabled(blocked).on_click(cx.listener(
                        move |this, _, w, cx| this.update_research(i, path.clone(), None, w, cx),
                    )));
                }
                ui = ui.child(bar);
            }
        }
        ui
    }
    pub(super) fn update_research(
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
