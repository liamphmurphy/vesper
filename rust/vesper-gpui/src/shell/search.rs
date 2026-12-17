//! Chat message search and anchored navigation from global results.
use super::*;
use vesper_app_core::api::parse_chat_summary;
use vesper_transport::Method;

#[derive(Default)]
pub(super) struct Search {
    query: String,
    pub(super) hits: Vec<Value>,
    status: Option<&'static str>,
    retry: Option<Value>,
    generation: usize,
}

fn snippet(hit: &Value) -> String {
    hit["snippet"]
        .as_str()
        .unwrap_or_default()
        .replace(['\u{e000}', '\u{e001}'], "")
        .split_whitespace()
        .take(24)
        .collect::<Vec<_>>()
        .join(" ")
}

impl Workspace {
    pub(super) fn search_messages(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().trim().to_owned();
        if self.client.is_none() || query.is_empty() {
            return;
        }
        let path = format!(
            "/api/v1/chat-search?{}",
            url::form_urlencoded::Serializer::new(String::new())
                .append_pair("q", &query)
                .finish()
        );
        self.matches = Search {
            query,
            generation: self.matches.generation + 1,
            status: Some("Searching…"),
            hits: vec![],
            retry: None,
        };
        let generation = self.matches.generation;
        self.request(Method::GET, path, None, w, cx, move |this, result, _, _| {
            if this.matches.generation != generation {
                return;
            }
            match result {
                Ok(v) => {
                    this.matches.hits = v["hits"].as_array().cloned().unwrap_or_default();
                    this.matches.status = this
                        .matches
                        .hits
                        .is_empty()
                        .then_some("No matching messages");
                }
                Err(e) => this.matches.status = Some(e),
            }
        });
        cx.notify();
    }
    pub(super) fn open_palette_message(
        &mut self,
        id: String,
        message: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.matches.query = self.search.read(cx).value().trim().to_owned();
        self.open_hit(
            &serde_json::json!({"chat_id":id,"message_id":message}),
            w,
            cx,
        )
    }
    pub(super) fn open_hit(&mut self, hit: &Value, w: &mut Window, cx: &mut Context<Self>) {
        let (Some(id), Some(message)) = (hit["chat_id"].as_str(), hit["message_id"].as_str())
        else {
            return;
        };
        if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return;
        }
        let id = id.to_owned();
        let message = message.to_owned();
        let archived = hit["archived"] == true;
        let pin = hit["result_key"]
            .as_str()
            .zip(hit["space_id"].as_str())
            .map(|(k, s)| (k.to_owned(), s.to_owned()));
        let generation = self.matches.generation + 1;
        self.matches.generation = generation;
        self.matches.retry = None;
        let retry = hit.clone();
        self.matches.status = Some("Opening…");
        let from = self.nav.current();
        let new_tab = self.wants_tab(w, cx);
        self.request(
            Method::GET,
            format!("/api/v1/chats/{id}"),
            None,
            w,
            cx,
            move |this, result, w, cx| {
                if generation != this.matches.generation
                    || this.nav.current() != from
                    || pin
                        .as_ref()
                        .is_some_and(|(_, space)| this.space_view.id.as_ref() != Some(space))
                    || (pin.is_none() && this.matches.query != this.search.read(cx).value().trim())
                {
                    return;
                }
                if result.is_err() {
                    this.matches.status = Some("Couldn’t load conversation. Try again.");
                    this.matches.retry = Some(retry);
                    this.desktop.warning =
                        Some("Couldn’t load conversation. Select the result to retry.");
                    cx.notify();
                    return;
                }
                let Some(chat) = result
                    .ok()
                    .and_then(parse_chat_summary)
                    .filter(|c| c.id == id)
                else {
                    this.matches.status = Some("Conversation no longer available");
                    this.desktop.warning = Some("Conversation no longer available.");
                    return;
                };
                if let Some((_, space)) = &pin
                    && chat.space_id.as_ref() != Some(space)
                {
                    this.desktop.warning = Some("This result is no longer in this Space.");
                    return;
                }
                this.searching = false;
                this.search.update(cx, |s, cx| s.set_value("", w, cx));
                this.matches.hits.clear();
                this.matches.status = None;
                this.area = sidebar::Area::Chats;
                this.archive_view = archived;
                let i = this.register_chat(chat, w, cx);
                this.pages[i].archived = archived;
                if let Some((key, _)) = &pin {
                    this.pages[i].results.selected = Some((message.clone(), key.clone()));
                }
                this.pages[i].jump = Some(message);
                let loaded = this.pages[i].session.is_some();
                this.navigate_to(i, new_tab, w, cx);
                if pin.is_some() {
                    this.pages[i].scroll.invalidate();
                    this.show_results(w, cx);
                    if w.viewport_size().width < px(800.) {
                        this.inspector = false;
                    }
                }
                if loaded {
                    this.reveal_match(i, w, cx);
                }
            },
        );
    }
    pub(super) fn reveal_match(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let d = &mut self.pages[i];
        let Some(id) = &d.jump else {
            return;
        };
        if let Some(n) = d.items.iter().position(|m| &m.id == id) {
            d.jump = None;
            if d.results.showing
                && let Some((msg, key)) = &d.results.selected
                && *msg == d.items[n].id
                && !d
                    .results
                    .entries
                    .iter()
                    .any(|entry| entry.message == *msg && entry.key == *key)
            {
                d.notice = Some("This result changed. Showing the original reply.".into());
            }
            if d.activity.is_note(n) {
                d.activity.reveal_note(n);
                d.scroll.invalidate();
            }
            d.scroll.scroll_to_top_of_item(n + usize::from(d.more));
        } else if !d.more {
            d.jump = None;
            d.notice = Some("That message is no longer in the conversation.".into());
        } else if self.nav.current() == i {
            self.older(i, w, cx);
        }
    }
    pub(super) fn message_search(&self, cx: &mut Context<Self>) -> Div {
        let query = self.search.read(cx).value();
        let query = query.trim();
        let mut panel = div().flex().flex_col().gap_1().text_xs();
        if self.client.is_none() || query.is_empty() {
            return panel;
        }
        panel = panel.child(
            Button::new("search-messages")
                .small()
                .ghost()
                .icon(IconName::Search)
                .label("Search messages")
                .on_click(cx.listener(|this, _, w, cx| this.search_messages(w, cx))),
        );
        if self.matches.query != query {
            return panel;
        }
        if let Some(note) = self.matches.status {
            panel = panel.child(note);
        }
        if let Some(hit) = self.matches.retry.clone() {
            panel = panel.child(
                Button::new("retry-hit")
                    .small()
                    .label("Retry")
                    .on_click(cx.listener(move |ws, _, w, cx| ws.open_hit(&hit, w, cx))),
            );
        }
        for (n, hit) in self.matches.hits.iter().enumerate() {
            let hit = hit.clone();
            let title = hit["chat_title"].as_str().unwrap_or("Chat").to_owned();
            let summary = snippet(&hit);
            panel = panel.child(
                div()
                    .id(("hit", n))
                    .p_2()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|v| v.bg(rgb(SURFACE)))
                    .tab_index(0)
                    .role(Role::Button)
                    .aria_label(format!("{title} · {summary}"))
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(div().text_color(rgb(MUTED)).child(summary))
                    .on_click(cx.listener(move |this, _, w, cx| this.open_hit(&hit, w, cx))),
            );
        }
        panel
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snippets_remove_private_markers() {
        assert_eq!(
            snippet(&serde_json::json!({"snippet":"\u{e000}Résumé\u{e001}\n  check"})),
            "Résumé check"
        );
    }
}

#[gpui::test]
fn offline_search_allows_retry(cx: &mut gpui::TestAppContext) {
    use gpui::{AppContext, VisualTestContext};
    cx.update(gpui_component::init);
    let mut view = None;
    let h = cx.open_window(size(px(960.), px(780.)), |w, cx| {
        let client = crate::live::documents_fixture_result(
            cx,
            |_, _, _| Err("Network unavailable"),
            |_| vec![],
        );
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.client = Some(client);
            s.open_hit(
                &serde_json::json!({"chat_id":"sample","message_id":"answer"}),
                w,
                cx,
            );
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ui = VisualTestContext::from_window(h.into(), cx);
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.as_ref().unwrap().read(cx);
        println!(
            "AUDIT open offline {:?} {:?}",
            s.matches.status, s.desktop.warning
        );
        assert_eq!(s.matches.retry.as_ref().unwrap()["message_id"], "answer");
    });
}
