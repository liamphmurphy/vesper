use super::*;
use crate::shell::style as hig;
use serde_json::json;
use std::{collections::HashMap, ops::Range, rc::Rc, time::Duration};
use vesper_client_chat::chat::{composer_commands::*, composer_context::*, prompt_template::*};
use vesper_transport::Method;

#[derive(Default)]
pub(in crate::shell) struct ContextPicker {
    active: Option<Menu>,
    labels: HashMap<String, String>,
}

struct Menu {
    epoch: Rc<()>,
    draft: SharedString,
    trigger: Trigger,
    persona: Option<String>,
    space: Option<String>,
    chat: Option<String>,
    rows: Vec<Row>,
    selected: usize,
    pending: usize,
    failed: bool,
}

struct Trigger {
    span: Range<usize>,
    query: String,
    slash: bool,
}

struct Row {
    label: String,
    action: Apply,
}

#[derive(Clone)]
enum Apply {
    Text(String),
    Pin(Value),
    Configure(Choice),
}

fn trigger(text: &str, cursor: usize) -> Option<Trigger> {
    let prefix = text.get(..cursor)?;
    let pos = || prefix.encode_utf16().count() as i64;
    if prefix.contains("[[")
        && let Some(t) = cc_chat_composer_detect_wiki_link_trigger(prefix.into(), pos())
    {
        return Some(Trigger {
            span: cursor - t.query.len() - 2..cursor,
            query: t.query,
            slash: false,
        });
    }
    // Limit @ and / to the current word. Never search for prose after a completed mention.
    let token = prefix.split_whitespace().next_back().unwrap_or("");
    if token.is_empty() || !prefix.ends_with(token) {
        return None;
    }
    if token.starts_with('/')
        && let Some(CcChatCommandMenuState::Command { query }) =
            cc_chat_composer_command_menu(token.into())
    {
        return Some(Trigger {
            span: cursor - token.len()..cursor,
            query,
            slash: true,
        });
    }
    if !token.contains('@') {
        return None;
    }
    let t = cc_chat_composer_detect_mention_trigger(prefix.into(), pos())?;
    if t.query.contains(char::is_whitespace) {
        return None;
    }
    Some(Trigger {
        span: cursor - t.query.len() - 1..cursor,
        query: t.query,
        slash: false,
    })
}

fn field<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn chip_key(v: &Value) -> String {
    cc_chat_context_chip_key(
        field(v, "kind").into(),
        String::new(),
        v["id"].as_str().map(str::to_owned),
        v["key"].as_str().map(str::to_owned),
        v["anchor"].as_str().map(str::to_owned),
    )
}

fn chat_link(id: &str, title: &str) -> Option<Row> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return None;
    }
    let safe = title.replace(['[', ']', '\\', '\n', '\r'], " ");
    Some(Row {
        label: format!("Chat link · {title}"),
        action: Apply::Text(format!("[{safe}](/chat/{id}) ")),
    })
}

fn hit(v: &Value) -> Option<Row> {
    let title = field(v, "title");
    let id = field(v, "id");
    let kind = field(v, "kind");
    let (badge, reference) = match kind {
        "chat" => return chat_link(id, title),
        "ticket" if !field(v, "display_id").is_empty() => {
            ("Ticket", json!({"kind":"ticket","key":v["display_id"]}))
        }
        _ if id.is_empty() => return None,
        "artifact" if v["artifact_type"] != "note" => {
            ("Artifact", json!({"kind":"artifact","id":id}))
        }
        "artifact" | "page" => ("Knowledge", json!({"kind":"page","id":id})),
        "canvas" => ("Canvas", json!({"kind":"canvas","id":id})),
        _ => return None,
    };
    Some(Row {
        label: format!("{badge} · {title}"),
        action: Apply::Pin(reference),
    })
}

fn templates(v: &Value, query: &str, persona: Option<String>, space: Option<String>) -> Vec<Row> {
    let mut by_id = HashMap::new();
    let mut inputs = vec![];
    for tpl in v["templates"].as_array().into_iter().flatten() {
        let id = field(tpl, "id");
        if id.is_empty() || field(tpl, "slug").is_empty() || field(tpl, "body").trim().is_empty() {
            continue;
        }
        by_id.insert(id, tpl);
        inputs.push(CcChatPromptTemplateInput {
            id: id.into(),
            slug: field(tpl, "slug").into(),
            title: field(tpl, "title").into(),
            description: field(tpl, "description").into(),
            persona_id: tpl["persona_id"].as_str().map(str::to_owned),
            space_id: tpl["space_id"].as_str().map(str::to_owned),
        });
    }
    cc_chat_prompt_template_matching_ids(inputs, query.into(), persona, space)
        .into_iter()
        .map(|id| {
            let tpl = by_id[id.as_str()];
            // Leave placeholders editable. Selecting a suggestion must never read the clipboard.
            let raw = field(tpl, "body");
            let input = if cc_chat_prompt_template_has_input_placeholder(raw.into()) {
                "{{input}}"
            } else {
                ""
            };
            let body = cc_chat_prompt_template_expand(
                raw.into(),
                input.into(),
                Some("{{clipboard}}".into()),
            );
            Row {
                label: format!(
                    "/{} · Template · {}",
                    field(tpl, "slug"),
                    field(tpl, "title")
                ),
                action: Apply::Text(body),
            }
        })
        .collect()
}

fn skills(v: &Value, query: &str, persona: Option<&str>, space: Option<&str>) -> Vec<Row> {
    let mut rows = vec![];
    for skill in v["skills"].as_array().into_iter().flatten() {
        let target = skill["target_id"].as_str().filter(|s| !s.is_empty());
        let scope = field(skill, "scope");
        let applies = match scope {
            "workspace" => true,
            "persona" => target.is_some() && target == persona,
            "space" => target.is_some() && target == space,
            _ => false,
        };
        let name = field(skill, "name");
        let body = field(skill, "body");
        if applies
            && skill["enabled"] == true
            && !name.is_empty()
            && !body.trim().is_empty()
            && [name, field(skill, "description")]
                .iter()
                .any(|s| s.to_lowercase().contains(query))
        {
            rows.push(Row {
                label: format!("/{name} · {scope} skill"),
                action: Apply::Text(body.into()),
            });
        }
    }
    rows
}

impl Menu {
    fn receive(&mut self, result: Result<Value, &'static str>, editing: bool) {
        self.pending -= 1;
        let Ok(v) = result else {
            self.failed = true;
            return;
        };
        let q = self.trigger.query.to_lowercase();
        if v["templates"].is_array() {
            self.rows
                .extend(templates(&v, &q, self.persona.clone(), self.space.clone()));
        } else if v["skills"].is_array() {
            self.rows.extend(skills(
                &v,
                &q,
                self.persona.as_deref(),
                self.space.as_deref(),
            ));
        } else if let Some(hits) = v["hits"].as_array() {
            for item in hits {
                let target = &item["target"];
                // Only this chat's own canvas list may provide canvas refs.
                if target["kind"] == "canvas"
                    || (target["kind"] == "chat" && target["id"].as_str() == self.chat.as_deref())
                {
                    continue;
                }
                if let Some(row) = hit(target) {
                    let duplicate = self
                        .rows
                        .iter()
                        .any(|old| match (&old.action, &row.action) {
                            (Apply::Pin(a), Apply::Pin(b)) => a == b,
                            (Apply::Text(a), Apply::Text(b)) => a == b,
                            _ => false,
                        });
                    if !duplicate && !(editing && matches!(row.action, Apply::Pin(_))) {
                        self.rows.push(row)
                    }
                }
            }
        } else {
            self.failed = true
        }
    }
}

impl Document {
    fn picker_ready(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| s.ready() && s.proposal.is_none())
            && !self.deleted
            && !self.archived
            && !self.mutating
    }
    fn current_menu(&self, cx: &App) -> Option<&Menu> {
        let m = self.ctx_picker.active.as_ref()?;
        let editor = self.editor.read(cx);
        let end = m.trigger.span.end;
        (self.picker_ready()
            && m.persona == self.options.persona
            && m.space == self.space_id
            && m.chat == self.existing
            && editor.selected_range() == (end..end)
            && editor.value() == m.draft)
            .then_some(m)
    }
}

impl Workspace {
    fn local_rows(&self, i: usize, t: &Trigger) -> Vec<Row> {
        let d = &self.pages[i];
        let q = t.query.to_lowercase();
        let mut rows = vec![];
        if t.slash {
            for (name, choice, allowed) in [
                ("attach", Choice::Attach, !d.editing),
                ("research", Choice::Research, !d.editing),
                ("temporary", Choice::Temporary, d.existing.is_none()),
            ] {
                if allowed && name.starts_with(&q) {
                    rows.push(Row {
                        label: format!("/{name}"),
                        action: Apply::Configure(choice),
                    })
                }
            }
            if t.span.start == 0 {
                for command in cc_chat_composer_slash_commands() {
                    let name = command.name;
                    if !name.starts_with(&q)
                        || !matches!(
                            name.as_str(),
                            "new"
                                | "stop"
                                | "queue"
                                | "steer"
                                | "aside"
                                | "outline"
                                | "memory"
                                | "model"
                                | "effort"
                                | "persona"
                                | "compact"
                                | "design"
                                | "schedule"
                        )
                    {
                        continue;
                    }
                    let label = format!("/{name}");
                    rows.push(Row {
                        action: Apply::Text(format!("{label} ")),
                        label,
                    });
                }
            }
            return rows;
        }
        let candidates = self
            .personas
            .iter()
            .map(|p| CcChatMentionCandidate {
                id: p.id.clone(),
                name: p.name.clone(),
                handle: None,
                is_default: false,
                in_chat_list: !self.hidden_personas.contains(&p.id),
            })
            .collect();
        for p in cc_chat_composer_rank_mention_candidates(
            candidates,
            q.clone(),
            d.options.persona.iter().cloned().collect(),
        )
        .into_iter()
        .take(8)
        {
            rows.push(Row {
                label: format!("Persona · @{}", p.name),
                action: Apply::Text(format!("@{} ", p.name)),
            })
        }
        if !d.editing {
            for canvas in &d.canvases {
                if field(canvas, "title").to_lowercase().contains(&q)
                    && let Some(row) =
                        hit(&json!({"kind":"canvas","id":canvas["id"],"title":canvas["title"]}))
                {
                    rows.push(row);
                }
            }
        }
        rows.extend(
            self.pages
                .iter()
                .filter_map(|p| {
                    let id = p.existing.as_deref()?;
                    if p.deleted
                        || p.existing == d.existing
                        || !p.page.title.to_lowercase().contains(&q)
                    {
                        return None;
                    }
                    chat_link(id, &p.page.title)
                })
                .take(6),
        );
        rows
    }

    pub(in crate::shell) fn observe_draft(
        &mut self,
        i: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.composer_page();
        let Some(d) = self.pages.get_mut(i) else {
            return;
        };
        d.ctx_picker.active = None;
        d.ctx_picker
            .labels
            .retain(|key, _| d.options.context_refs.iter().any(|v| chip_key(v) == *key));
        cx.notify();
        if current != i || self.client.is_none() || !d.picker_ready() {
            return;
        }
        let editor = d.editor.read(cx);
        let draft = editor.value();
        if !editor.selected_range().is_empty() {
            return;
        }
        let Some(t) = trigger(&draft, editor.cursor()) else {
            return;
        };
        if t.query.len() > 500
            || d.editor
                .update(cx, |s, cx| s.marked_text_range(w, cx).is_some())
        {
            return;
        }
        let mut paths = vec![];
        if t.slash {
            paths.push("/api/v1/prompt-templates".to_string());
            paths.push("/api/v1/active-skills".to_string());
        } else if !t.query.trim().is_empty() {
            let query = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("q", &t.query)
                .finish();
            paths.push(format!("/api/v1/search?{query}"));
        }
        let rows = self.local_rows(i, &t);
        let epoch = Rc::new(());
        let d = &mut self.pages[i];
        d.ctx_picker.active = Some(Menu {
            epoch: epoch.clone(),
            draft,
            trigger: t,
            persona: d.options.persona.clone(),
            space: d.space_id.clone(),
            chat: d.existing.clone(),
            rows,
            selected: 0,
            pending: paths.len(),
            failed: false,
        });
        if paths.is_empty() {
            return;
        }
        cx.spawn_in(w, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(160))
                .await;
            let _ = this.update_in(cx, |this, w, cx| {
                if !this.request_current(i, &epoch, cx) {
                    return;
                }
                for path in paths {
                    let epoch = epoch.clone();
                    this.request(
                        Method::GET,
                        path,
                        None,
                        w,
                        cx,
                        move |this, result, _, cx| {
                            if !this.request_current(i, &epoch, cx) {
                                return;
                            }
                            let d = &mut this.pages[i];
                            let m = d.ctx_picker.active.as_mut().unwrap();
                            m.receive(result, d.editing);
                        },
                    );
                }
            });
        })
        .detach();
    }

    // Retire a pending menu on navigation or caret changes so returning to the
    // same draft cannot resurrect a permanently loading list.
    fn request_current(&mut self, i: usize, epoch: &Rc<()>, cx: &mut Context<Self>) -> bool {
        if self.menu_matches(i, epoch, cx) {
            return true;
        }
        if let Some(d) = self.pages.get_mut(i)
            && d.ctx_picker
                .active
                .as_ref()
                .is_some_and(|m| Rc::ptr_eq(epoch, &m.epoch))
        {
            d.ctx_picker.active = None;
            cx.notify();
        }
        false
    }

    fn menu_matches(&self, i: usize, epoch: &Rc<()>, cx: &App) -> bool {
        self.composer_page() == i
            && self.client.is_some()
            && self
                .pages
                .get(i)
                .and_then(|d| d.current_menu(cx))
                .is_some_and(|m| Rc::ptr_eq(epoch, &m.epoch))
    }

    fn apply_row(
        &mut self,
        i: usize,
        epoch: &Rc<()>,
        index: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.menu_matches(i, epoch, cx) {
            return;
        }
        let d = &mut self.pages[i];
        let m = d.ctx_picker.active.as_ref().unwrap();
        let Some(row) = m.rows.get(index) else { return };
        let span = m.trigger.span.clone();
        let mut configure = None;
        let text = match row.action.clone() {
            Apply::Text(text) => text,
            Apply::Pin(reference) => {
                if d.editing {
                    return;
                }
                let key = chip_key(&reference);
                let refs = &mut d.options.context_refs;
                if cc_chat_context_can_add_chip(refs.iter().map(chip_key).collect(), key.clone()) {
                    d.ctx_picker.labels.insert(key, row.label.clone());
                    refs.push(reference);
                } else if !refs.contains(&reference) {
                    d.notice = Some("Remove a context item before adding another.".into());
                    cx.notify();
                    return;
                }
                String::new()
            }
            Apply::Configure(choice) => {
                configure = Some(choice);
                String::new()
            }
        };
        d.ctx_picker.active = None;
        d.editor.update(cx, |s, cx| {
            s.focus(w, cx);
            let input = text.find("{{input}}").map(|n| span.start + n);
            s.set_selected_range(span, cx);
            s.replace(text, w, cx);
            if let Some(n) = input {
                s.set_selected_range(n..n + "{{input}}".len(), cx)
            }
        });
        if let Some(choice) = configure {
            self.pick(i, &choice, w, cx)
        }
        cx.notify();
    }

    pub(super) fn context_key(
        &mut self,
        i: usize,
        key: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let d = &mut self.pages[i];
        if d.editor
            .update(cx, |s, cx| s.marked_text_range(w, cx).is_some())
        {
            cx.propagate();
            return;
        }
        let Some(menu) = d.current_menu(cx) else {
            if key == "enter" && self.composer_page() == i {
                cx.stop_propagation();
                self.send(w, cx);
            } else {
                cx.propagate()
            }
            return;
        };
        cx.stop_propagation();
        if key == "enter"
            && menu.trigger.span.start == 0
            && menu.trigger.slash
            && cc_chat_composer_slash_commands().iter().any(|c| {
                c.name == menu.trigger.query
                    && c.args.is_none()
                    && (c.name != "temp" || d.existing.is_some() || d.options.temporary)
            })
        {
            self.pages[i].ctx_picker.active = None;
            self.send(w, cx);
            return;
        }
        let n = menu.rows.len();
        match key {
            "escape" => d.ctx_picker.active = None,
            "up" | "down" if n > 0 => {
                let next = (menu.selected + if key == "up" { n - 1 } else { 1 }) % n;
                d.ctx_picker.active.as_mut().unwrap().selected = next;
            }
            "enter" | "tab" if n > 0 => {
                let epoch = menu.epoch.clone();
                let selected = menu.selected;
                self.apply_row(i, &epoch, selected, w, cx);
            }
            "enter" | "tab" if menu.pending == 0 => d.ctx_picker.active = None,
            _ => {}
        }
        cx.notify();
    }

    pub(super) fn suggestions(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let d = &self.pages[i];
        let mut panel = div().flex().flex_col().w_full().text_xs();
        let short = |s: &str| s.chars().take(48).collect::<String>();
        if !d.options.context_refs.is_empty() {
            panel = panel.child(div().flex().flex_wrap().gap_1().children(
                d.options.context_refs.iter().enumerate().map(|(index, r)| {
                    let key = chip_key(r);
                    let title = d
                        .ctx_picker
                        .labels
                        .get(&key)
                        .map(String::as_str)
                        .unwrap_or(&key);
                    Button::new(("context-chip", index))
                        .small()
                        .label(short(title))
                        .tooltip(title.to_owned())
                        .icon(IconName::Close)
                        .disabled(d.session.as_ref().is_some_and(|s| s.busy))
                        .on_click(cx.listener(move |this, _, w, cx| {
                            let d = &mut this.pages[i];
                            d.options.context_refs.retain(|v| chip_key(v) != key);
                            d.ctx_picker.labels.remove(&key);
                            d.editor.update(cx, |s, cx| s.focus(w, cx));
                            cx.notify()
                        }))
                }),
            ));
        }
        let Some(m) = d.current_menu(cx) else {
            return panel;
        };
        let source = if m.trigger.slash {
            "Commands · Templates · Skills"
        } else {
            "Context · Type to search Knowledge"
        };
        let status = if m.pending > 0 {
            "Loading…"
        } else if m.failed {
            "Some results unavailable"
        } else if m.rows.is_empty() {
            "No matches"
        } else {
            "↑↓  Select   ↵  Apply"
        };
        panel = panel.child(
            div()
                .text_color(rgb(MUTED))
                .child(format!("{source}   {status}   Esc  Close")),
        );
        let start = m.selected / 5 * 5;
        for (index, row) in m.rows.iter().enumerate().skip(start).take(5) {
            let epoch = m.epoch.clone();
            panel = panel.child(
                div()
                    .id(("context-option", index))
                    .cursor_pointer()
                    .rounded_md()
                    .px_2()
                    .py_1()
                    .when(index == m.selected, |v| v.bg(rgb(BORDER)))
                    .hover(|v| v.bg(rgb(hig::HOVER)))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(short(&row.label))
                    .on_click(
                        cx.listener(move |this, _, w, cx| this.apply_row(i, &epoch, index, w, cx)),
                    ),
            );
        }
        if m.rows.len() > 5 {
            let epoch = m.epoch.clone();
            let count = m.rows.len();
            panel = panel.child(
                Button::new("more-context")
                    .small()
                    .ghost()
                    .label(format!(
                        "{}–{} of {count} · Next",
                        start + 1,
                        (start + 5).min(count)
                    ))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        if this.menu_matches(i, &epoch, cx) {
                            let d = &mut this.pages[i];
                            let menu = d.ctx_picker.active.as_mut().unwrap();
                            menu.selected = if start + 5 >= menu.rows.len() {
                                0
                            } else {
                                start + 5
                            };
                            d.editor.update(cx, |s, cx| s.focus(w, cx));
                            cx.notify()
                        }
                    })),
            );
        }
        panel
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn mention_list_respects_persona_visibility_and_keeps_participants(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        cx.open_window(size(px(820.), px(700.)), |w, cx| {
            let ws = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                let people = json!({"personas":[
                    {"id":"1","name":"Iris","in_chat_list":false},
                    {"id":"2","name":"Judy"}
                ]});
                ws.update_personas(&people, w, cx);
                let query = trigger("@ir", 3).unwrap();
                let has_iris = |s: &Workspace| {
                    s.local_rows(0, &query)
                        .iter()
                        .any(|row| row.label.contains("@Iris"))
                };
                assert!(!has_iris(&ws));
                assert!(!ws.hidden_personas.contains("2"));
                ws.pages[0].options.persona = Some("1".into());
                assert!(has_iris(&ws));
                ws
            });
            gpui_component::Root::new(ws, w, cx)
        });
    }

    #[test]
    fn only_the_trigger_at_the_caret_is_replaced() {
        for (before, query, slash) in [
            ("🌙 ask @jud", "jud", false),
            ("🌙 ask /rev", "rev", true),
            ("🌙 ask [[road map", "road map", false),
        ] {
            let mut draft = format!("{before} later");
            let t = trigger(&draft, before.len()).unwrap();
            assert_eq!(t.query, query);
            assert_eq!(t.slash, slash);
            draft.replace_range(t.span, "here");
            assert_eq!(draft, "🌙 ask here later");
        }
        for draft in [
            "name@example.com",
            "code `@foo",
            "@Judy hello",
            "//escaped",
            "https://example.com",
            "/foo ",
        ] {
            assert!(trigger(draft, draft.len()).is_none(), "{draft}");
        }
    }
    #[test]
    fn pin_only_supported_targets() {
        let page = json!({"kind":"artifact","artifact_type":"note","id":"p","title":"Plan"});
        let Apply::Pin(r) = hit(&page).unwrap().action else {
            panic!()
        };
        assert_eq!(r, json!({"kind":"page","id":"p"}));
        let Apply::Pin(ticket) = hit(&json!({"kind":"ticket","display_id":"X-3"}))
            .unwrap()
            .action
        else {
            panic!()
        };
        assert_eq!(ticket, json!({"kind":"ticket","key":"X-3"}));
        assert!(matches!(
            hit(&json!({"kind":"chat","id":"c"})).unwrap().action,
            Apply::Text(_)
        ));
        assert!(hit(&json!({"kind":"persona","id":"p"})).is_none());
        assert!(hit(&json!({"kind":"page"})).is_none());
    }
    #[test]
    fn scoped_templates_keep_placeholders_and_plain_prompts() {
        let v = json!({"templates":[
            {"id":"1","slug":"review","body":"Plain"},
            {"id":"2","slug":"review","body":"Check {{ input }} {{clipboard}}","space_id":"s"}
        ]});
        let rows = templates(&v, "rev", None, Some("s".into()));
        assert_eq!(rows.len(), 1);
        assert!(
            matches!(&rows[0].action,Apply::Text(body) if body=="Check {{input}} {{clipboard}}")
        );
        assert!(
            matches!(&templates(&v,"rev",None,None)[0].action,Apply::Text(body) if body=="Plain")
        );
    }
    #[test]
    fn search_deduplicates_hits_and_excludes_foreign_canvases_and_current_chat() {
        let mut menu = Menu {
            epoch: Rc::new(()),
            draft: "@road".into(),
            trigger: trigger("@road", 5).unwrap(),
            persona: None,
            space: None,
            chat: Some("current".into()),
            rows: vec![],
            selected: 0,
            pending: 1,
            failed: false,
        };
        let page =
            json!({"target":{"kind":"artifact","artifact_type":"note","id":"p","title":"Roadmap"}});
        menu.receive(
            Ok(json!({"hits":[page,page,
                {"target":{"kind":"canvas","id":"foreign"}},
                {"target":{"kind":"chat","id":"current"}},
                {"target":{"kind":"chat","id":"other","title":"Roads"}}
            ]})),
            false,
        );
        assert_eq!(menu.rows.len(), 2);
        assert_eq!(menu.pending, 0);
        assert!(matches!(&menu.rows[1].action,Apply::Text(body) if body=="[Roads](/chat/other) "));
    }
    #[test]
    fn skill_must_match_active_scope() {
        let v = json!({"skills":[
            {"name":"review","enabled":true,"scope":"persona","target_id":"a","body":"Review it"},
            {"name":"review","enabled":false,"scope":"workspace","body":"Disabled"},
            {"name":"review","enabled":true,"scope":"space","target_id":"b","body":"Other"}
        ]});
        assert!(skills(&v, "rev", None, None).is_empty());
        assert_eq!(skills(&v, "rev", Some("a"), None).len(), 1);
        assert!(skills(&v, "xyz", Some("a"), None).is_empty());
    }
}
