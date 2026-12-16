use super::*;
use crate::shell::style as hig;
use completion::{
    CandidateKind as Kind, CompletionCandidate as Candidate, CompletionTrigger as Trigger,
    TriggerKind,
};
use std::collections::HashSet;
use vesper_client_knowledge::panels::library;

#[derive(Default)]
pub(super) struct Suggestions {
    range: Range<usize>,
    trigger: Option<Trigger>,
    rows: Vec<Candidate>,
    active: usize,
    scroll: ScrollHandle,
    dismissed: Option<usize>,
    catalog: Vec<Candidate>,
    requested: HashSet<&'static str>,
    loading: HashSet<&'static str>,
    failed: HashSet<&'static str>,
}

const PAGES: &str = "/api/v1/knowledge/pages?include_agent=true&limit=200";
const FILES: &str = "/api/v1/knowledge/attachments";
const IMAGES: &str = "/api/v1/library?kind=image&offset=0";

fn sources(trigger: &Trigger) -> &'static [&'static str] {
    match trigger.kind {
        TriggerKind::Page | TriggerKind::Tag => &[PAGES],
        TriggerKind::Embed => &[FILES, IMAGES],
        TriggerKind::BlockId { .. } | TriggerKind::Heading { .. } => &[],
    }
}

fn candidate(kind: Kind, title: &str, reference: &str, detail: &str) -> Candidate {
    Candidate {
        kind,
        title: if title.is_empty() { reference } else { title }.to_owned(),
        insert_ref: reference.to_owned(),
        detail: detail.to_owned(),
        symbol_name: None,
    }
}

pub(super) fn catalog(data: &Value) -> Vec<Candidate> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for row in data["rows"].as_array().into_iter().flatten() {
        let title = row["title"].as_str().unwrap_or_default();
        let path = row["path"].as_str().unwrap_or_default();
        let reference = if path.is_empty() { title } else { path };
        if !reference.is_empty() {
            out.push(candidate(Kind::Page, title, reference, path));
        }
        for tag in row["properties"]["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let tag = tag.trim().trim_start_matches('#');
            if !tag.is_empty() && seen.insert(tag.to_lowercase()) {
                out.push(candidate(Kind::Tag, &format!("#{tag}"), tag, "Tag"));
            }
        }
    }
    for row in data["attachments"].as_array().into_iter().flatten() {
        if let Some(reference) = row["ref"].as_str().filter(|s| !s.is_empty()) {
            out.push(candidate(
                Kind::Embed,
                row["filename"].as_str().unwrap_or_default(),
                reference,
                row["path"].as_str().unwrap_or("Attachment"),
            ));
        }
    }
    for row in data["items"].as_array().into_iter().flatten() {
        let Some(id) = row["id"].as_str() else {
            continue;
        };
        if !library::is_knowledge_embeddable(
            row["kind"].as_str().unwrap_or_default(),
            row["content_type"].as_str(),
        ) {
            continue;
        }
        let title = row["title"].as_str().filter(|s| !s.is_empty());
        let name = row["filename"].as_str();
        out.push(candidate(
            Kind::Embed,
            title.or(name).unwrap_or_default(),
            &library::embed_ref(id, title, name),
            "Library",
        ));
    }
    out
}

pub(super) fn local_candidates(text: &str) -> Vec<Candidate> {
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for token in syntax::scan(text) {
        let item = match token.kind {
            SyntaxKind::Heading { level } => {
                let title = utf16::utf16_slice(text, token.content_range).trim();
                candidate(Kind::Heading, title, title, &format!("H{level}"))
            }
            SyntaxKind::BlockId { id } => {
                candidate(Kind::BlockId, &format!("^{id}"), &id, "Block ID")
            }
            _ => continue,
        };
        if !item.insert_ref.is_empty() && seen.insert((item.kind, item.insert_ref.to_lowercase())) {
            rows.push(item);
        }
    }
    rows
}

fn trigger_at(text: &str, caret: usize) -> Option<Trigger> {
    let line = text.get(..caret)?.rsplit(['\n', '\r']).next()?;
    if !line.contains("[[") && !line.contains('#') {
        return None;
    }
    completion::match_trigger(text, utf16::byte_to_utf16(text, caret))
}

impl Suggestions {
    pub(super) fn caret_changed(&self, range: Range<usize>) -> bool {
        self.range != range
    }

    fn rank(&mut self, trigger: Trigger, local: Option<Vec<Candidate>>) {
        self.rows = completion::rank_candidates(
            local.as_deref().unwrap_or(&self.catalog),
            &trigger,
            Some(24),
        );
        self.trigger = Some(trigger);
        self.active = 0;
        self.scroll = ScrollHandle::new();
    }
}

impl Workspace {
    pub(super) fn dismiss_note_menu(&mut self, cx: &mut Context<Self>) {
        let menu = &mut self.knowledge.edit.suggestions;
        if menu.trigger.take().is_some() {
            menu.rows.clear();
            cx.notify();
        }
    }

    pub(super) fn update_note_menu(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let note = &mut self.knowledge;
        let generation = note.generation;
        let menu = &mut note.edit.suggestions;
        let state = note.editor.read(cx);
        menu.range = state.selected_range();
        let trigger = (menu.range.is_empty()
            && state.focus_handle(cx).is_focused(w)
            && note.edit.mode != Mode::Preview
            && note.edit.link_selection.is_none())
        .then(|| trigger_at(&state.value(), menu.range.start))
        .flatten();
        let Some(trigger) = trigger else {
            menu.dismissed = None;
            self.dismiss_note_menu(cx);
            return;
        };
        if menu.dismissed == Some(trigger.trigger_offset()) {
            return;
        }
        menu.dismissed = None;
        let paths = sources(&trigger);
        menu.rank(
            trigger,
            paths.is_empty().then(|| local_candidates(&state.value())),
        );
        let requests: Vec<_> = paths
            .iter()
            .copied()
            .filter(|path| menu.requested.insert(*path))
            .collect();
        menu.loading.extend(requests.iter().copied());
        for path in requests {
            self.note_request(
                Method::GET,
                path.to_owned(),
                None,
                w,
                cx,
                move |this, result, w, cx| {
                    if this.knowledge.generation != generation {
                        return;
                    }
                    let menu = &mut this.knowledge.edit.suggestions;
                    menu.loading.remove(path);
                    match result {
                        Ok(data) => menu.catalog.extend(catalog(&data)),
                        Err(_) => {
                            menu.failed.insert(path);
                        }
                    }
                    if menu
                        .trigger
                        .as_ref()
                        .is_some_and(|trigger| sources(trigger).contains(&path))
                    {
                        this.update_note_menu(w, cx);
                    }
                },
            );
        }
        cx.notify();
    }

    fn accept_note_candidate(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let menu = &self.knowledge.edit.suggestions;
        let (Some(trigger), Some(row)) = (menu.trigger.clone(), menu.rows.get(index)) else {
            return;
        };
        let insertion = completion::insertion(row, &trigger);
        if row.kind == Kind::Tag {
            // The completed #tag is itself a valid trigger.
            self.knowledge.edit.suggestions.dismissed = Some(trigger.trigger_offset());
        }
        self.dismiss_note_menu(cx);
        self.note_transform(w, cx, |text, range| {
            if range.length != 0 || completion::match_trigger(text, range.location)? != trigger {
                return None;
            }
            Some(EditResult {
                text: completion::apply_insertion(&insertion, text),
                selection: Utf16Range::new(insertion.new_caret_utf16, 0),
            })
        });
    }

    pub(super) fn handle_note_suggestion(
        &mut self,
        key: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let menu = &mut self.knowledge.edit.suggestions;
        let Some(trigger) = &menu.trigger else {
            return false;
        };
        if menu.range != self.knowledge.editor.read(cx).selected_range() {
            return false;
        }
        let active = menu.active;
        match key {
            "escape" => {
                menu.dismissed = Some(trigger.trigger_offset());
                self.dismiss_note_menu(cx);
            }
            "up" | "down" if !menu.rows.is_empty() => {
                menu.active = completion::move_selection(
                    active,
                    menu.rows.len(),
                    if key == "up" { -1 } else { 1 },
                );
                menu.scroll.scroll_to_item(menu.active);
                cx.notify();
            }
            "tab" | "enter" if !menu.rows.is_empty() => self.accept_note_candidate(active, w, cx),
            _ => return false,
        }
        true
    }

    pub(super) fn note_menu_view(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let menu = &self.knowledge.edit.suggestions;
        let paths = sources(menu.trigger.as_ref()?);
        let mut panel = div()
            .id("note-completions")
            .absolute()
            .left(px(28.))
            .bottom(px(16.))
            .w(px(300.))
            .max_w(relative(0.9))
            .max_h(px(220.))
            .p_1()
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER))
            .rounded_lg()
            .shadow_lg()
            .occlude()
            .track_scroll(&menu.scroll)
            .overflow_y_scroll();
        if menu.rows.is_empty() {
            let message = if paths.iter().any(|p| menu.loading.contains(p)) {
                "Loading suggestions…"
            } else if paths.iter().any(|p| menu.failed.contains(p)) {
                "Suggestions unavailable"
            } else {
                "No matching suggestions"
            };
            panel = panel.child(div().p_2().text_xs().text_color(rgb(MUTED)).child(message));
        }
        for (index, row) in menu.rows.iter().enumerate() {
            let icon = match row.kind {
                Kind::Page => Glyph::FileText,
                Kind::Tag => Glyph::Tag,
                Kind::Heading => Glyph::Heading,
                Kind::BlockId => Glyph::Hash,
                Kind::Embed => Glyph::Image,
            };
            panel = panel.child(
                div()
                    .id(("note-candidate", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py(px(5.))
                    .cursor_pointer()
                    .rounded_md()
                    .text_xs()
                    .when(menu.active == index, |v| v.bg(rgb(BORDER)))
                    .hover(|v| v.bg(rgb(hig::HOVER)))
                    .child(
                        gpui_component::Icon::new(icon)
                            .size(px(14.))
                            .text_color(rgb(hig::BLUE)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(row.title.clone()))
                            .when(!row.detail.is_empty(), |v| {
                                v.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(rgb(MUTED))
                                        .truncate()
                                        .child(row.detail.clone()),
                                )
                            }),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, w, cx| {
                            w.prevent_default();
                            cx.stop_propagation();
                            this.accept_note_candidate(index, w, cx);
                        }),
                    ),
            );
        }
        Some(panel)
    }
}
