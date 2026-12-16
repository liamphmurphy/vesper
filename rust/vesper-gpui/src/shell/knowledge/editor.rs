use super::*;

use gpui_component::input::{
    Backspace, Enter, Escape, IndentInline, InputHitArea, MoveDown, MoveUp, OutdentInline,
};
use gpui_kit_assets::IconName as Glyph;
use std::ops::Range;
use vesper_client_knowledge::editor::{
    completion, formatting,
    smart_editing::{self, EditResult},
    syntax::{self, SyntaxKind},
    utf16::{self, Utf16Range},
};

mod grid;
mod inline;
mod links;
pub(super) mod pdf;
mod preview;
mod suggest;
#[cfg(test)]
mod tests;
pub(super) mod toolbar;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Mode {
    #[default]
    Edit,
    Split,
    Preview,
}

pub(in crate::shell) struct Edit {
    mode: Mode,
    grid: Option<grid::Grid>,
    url: Entity<InputState>,
    link_selection: Option<Range<usize>>,
    suggestions: suggest::Suggestions,
    selection_observer: Option<Subscription>,
    preview: Option<preview::Preview>,
    pictures: inline::Pictures,
    links: links::Links,
}

impl Edit {
    pub(in crate::shell) fn new(w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        Self {
            mode: Mode::Edit,
            grid: None,
            url: cx.new(|cx| InputState::new(w, cx).placeholder("https://…")),
            link_selection: None,
            suggestions: Default::default(),
            selection_observer: None,
            preview: None,
            pictures: Default::default(),
            links: Default::default(),
        }
    }
}

fn paste_note_link(text: &str, range: Utf16Range, pasted: &str) -> Option<EditResult> {
    use vesper_client_knowledge::panels::library;
    if range.length > 0 {
        return formatting::paste_url_over_selection(text, range, pasted);
    }
    let id = library::library_item_id_from_url(pasted)?;
    formatting::paste_library_embed(text, range, &library::embed_markdown(&id, None, None))
}

fn selection(text: &str, bytes: Range<usize>) -> Utf16Range {
    Utf16Range::new(
        utf16::byte_to_utf16(text, bytes.start),
        utf16::utf16_len(&text[bytes]),
    )
}

fn byte_range(text: &str, range: Utf16Range) -> Range<usize> {
    let (start, end) = utf16::utf16_range_to_byte_range(text, range);
    start..end
}

// A minimal replacement keeps the scroll position, limits history to the affected
// span and emits the same Change as typing. set_value is only for page loads.
fn apply_result(
    editor: &mut EditorState,
    old: &str,
    result: EditResult,
    w: &mut Window,
    cx: &mut Context<EditorState>,
) {
    if let Some(delta) = syntax::minimal_edit_delta(old, &result.text) {
        let range = byte_range(old, delta.old_range);
        let replacement = byte_range(&result.text, delta.new_range);
        editor.set_selected_range(range, cx);
        editor.replace(result.text[replacement].to_owned(), w, cx);
    }
    editor.set_selected_range(byte_range(&result.text, result.selection), cx);
}

impl Workspace {
    pub(in crate::shell) fn reset_note_editor(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let note = &mut self.knowledge;
        note.edit.mode = Mode::Edit;
        note.edit.grid = None;
        note.edit.link_selection = None;
        note.edit.preview = None;
        note.edit.suggestions = Default::default();
        note.edit.pictures = Default::default();
        note.edit.links = Default::default();
        note.editor.update(cx, |state, cx| {
            state.set_searchable(true, cx);
            state.close_search(cx);
        });
        // Arrow and pointer movement can change the trigger without a Change.
        note.edit.selection_observer =
            Some(cx.observe_in(&note.editor, w, |this, editor, w, cx| {
                this.update_link_brackets(cx);
                let state = editor.read(cx);
                if !state.focus_handle(cx).is_focused(w) {
                    this.dismiss_note_menu(cx);
                } else if this
                    .knowledge
                    .edit
                    .suggestions
                    .caret_changed(state.selected_range())
                {
                    this.update_note_menu(w, cx);
                }
            }));
        cx.notify();
    }

    pub(in crate::shell) fn note_text_changed(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.knowledge.edit.link_selection = None;
        if self
            .knowledge
            .edit
            .grid
            .as_ref()
            .is_some_and(|grid| !grid.current(&self.knowledge.editor.read(cx).value()))
        {
            self.knowledge.edit.grid = None;
        }
        self.sync_note_media(cx);
        self.sync_note_links(cx);
        self.refresh_note_preview(cx);
        self.update_note_menu(w, cx);
        cx.notify();
    }

    fn note_transform(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
        transform: impl FnOnce(&str, Utf16Range) -> Option<EditResult>,
    ) -> bool {
        self.knowledge.editor.update(cx, |editor, cx| {
            if editor.marked_text_range(w, cx).is_some() {
                return false;
            }
            let text = editor.value();
            let Some(result) = transform(&text, selection(&text, editor.selected_range())) else {
                return false;
            };
            apply_result(editor, &text, result, w, cx);
            editor.focus(w, cx);
            true
        })
    }

    fn note_input_action(&mut self, key: &str, w: &mut Window, cx: &mut Context<Self>) {
        let input = &self.knowledge.editor;
        if !input.focus_handle(cx).is_focused(w)
            || input.update(cx, |s, cx| s.marked_text_range(w, cx).is_some())
        {
            return;
        }
        if self.handle_note_suggestion(key, w, cx)
            || matches!(key, "tab" | "backtab" | "enter" | "backspace")
                && self.note_transform(w, cx, |text, range| match key {
                    "enter" => smart_editing::handle_newline(text, range),
                    "tab" | "backtab" => {
                        smart_editing::handle_tab(text, range, key == "backtab", "  ")
                    }
                    "backspace" => smart_editing::handle_backspace(text, range),
                    _ => None,
                })
        {
            cx.stop_propagation();
        }
    }

    fn open_cursor_link(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let editor = self.knowledge.editor.read(cx);
        let text = editor.value();
        let offset = editor.selected_range().start;
        let cursor = utf16::byte_to_utf16(&text, offset);
        let target = syntax::hit_test_link(cursor, &text, None).or_else(|| {
            text.get(..offset)?
                .ends_with("]]")
                .then(|| syntax::hit_test_link(cursor.saturating_sub(1), &text, None))
                .flatten()
        });
        if let Some(target) = target.filter(|t| !t.is_embed) {
            w.prevent_default();
            cx.stop_propagation();
            self.resolve_wiki(target.ref_str, true, w, cx);
        }
    }

    fn note_keystroke(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        use toolbar::Tool;
        let stroke = &e.keystroke;
        let mods = stroke.modifiers;
        if !self.knowledge.editor.focus_handle(cx).is_focused(w) {
            return;
        }
        if mods.secondary(cx) && stroke.key == "enter" && !mods.alt && !mods.shift {
            self.open_cursor_link(w, cx);
            return;
        }
        if mods.secondary(cx) {
            let tool = match (stroke.key.as_str(), mods.shift, mods.alt) {
                ("b", false, false) => Tool::Wrap("**"),
                ("i", false, false) => Tool::Wrap("*"),
                ("x", true, false) => Tool::Wrap("~~"),
                ("e", false, false) => Tool::Wrap("`"),
                ("k", false, true) => Tool::Link,
                ("z", false, false) => Tool::Undo,
                ("z", true, false) | ("y", false, false) => Tool::Redo,
                ("s", false, false) => Tool::Save,
                _ => return,
            };
            self.note_tool(tool, w, cx);
        } else if !mods.control && !mods.platform && !mods.alt {
            let Some(ch @ ("[" | "]" | "*" | "`")) = stroke.key_char.as_deref() else {
                return;
            };
            if !self.note_transform(w, cx, |text, range| {
                smart_editing::handle_typed_text(ch, text, range)
            }) {
                return;
            }
        } else {
            return;
        }
        w.prevent_default();
        cx.stop_propagation();
    }

    fn note_source(&self, cx: &mut Context<Self>) -> Div {
        let weak = cx.weak_entity();
        let input = gpui_component::input::Editor::new(&self.knowledge.editor)
            .font_family(if cfg!(target_os = "macos") {
                ".SystemUIFont"
            } else {
                "sans-serif"
            })
            .aria_label("Markdown source")
            .appearance(false)
            .bordered(false)
            .h(relative(1.))
            .text_size(px(15. * self.hub.appearance.content_scale()))
            .line_height(px(23. * self.hub.appearance.content_scale()))
            .text_color(rgb(TEXT))
            .on_paste(move |item, w, cx| {
                let Some(pasted) = item.text() else {
                    return false;
                };
                weak.update(cx, |this, cx| {
                    this.note_transform(w, cx, |text, range| paste_note_link(text, range, &pasted))
                })
                .unwrap_or(false)
            });
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .justify_center()
            .px(px(16.))
            .pt(px(8.))
            .pb(px(18.))
            .child(
                div()
                    .size_full()
                    .max_w(px(764.))
                    .relative()
                    .overflow_hidden()
                    .capture_action(
                        cx.listener(|this, _: &MoveUp, w, cx| this.note_input_action("up", w, cx)),
                    )
                    .capture_action(cx.listener(|this, _: &MoveDown, w, cx| {
                        this.note_input_action("down", w, cx)
                    }))
                    .capture_action(cx.listener(|this, _: &Escape, w, cx| {
                        this.note_input_action("escape", w, cx)
                    }))
                    .capture_action(cx.listener(|this, _: &IndentInline, w, cx| {
                        this.note_input_action("tab", w, cx)
                    }))
                    .capture_action(cx.listener(|this, _: &OutdentInline, w, cx| {
                        this.note_input_action("backtab", w, cx)
                    }))
                    .capture_action(cx.listener(|this, _: &Backspace, w, cx| {
                        this.note_input_action("backspace", w, cx)
                    }))
                    .capture_action(cx.listener(|this, e: &Enter, w, cx| {
                        if e.secondary && !e.shift {
                            this.open_cursor_link(w, cx);
                        } else if !e.shift {
                            this.note_input_action("enter", w, cx);
                        }
                    }))
                    .capture_key_down(cx.listener(Self::note_keystroke))
                    .capture_any_mouse_down(cx.listener(|this, e: &MouseDownEvent, w, cx| {
                        if e.button != MouseButton::Left || !e.modifiers.secondary(cx) {
                            return;
                        }
                        let state = this.knowledge.editor.read(cx);
                        let Some(InputHitArea::Text { offset, .. }) =
                            state.hit_test(e.position).map(|h| h.area)
                        else {
                            return;
                        };
                        let text = state.value();
                        if let Some(target) =
                            syntax::hit_test_link(utf16::byte_to_utf16(&text, offset), &text, None)
                            && !target.is_embed
                        {
                            w.prevent_default();
                            cx.stop_propagation();
                            this.resolve_wiki(target.ref_str, true, w, cx);
                        }
                    }))
                    .child(input)
                    .children(self.note_media_layer(cx)),
            )
    }

    pub(in crate::shell) fn note_editor(&self, cx: &mut Context<Self>) -> Div {
        let edit = &self.knowledge.edit;
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .child(self.note_format_bar(cx))
            .child(
                div()
                    .flex()
                    .justify_center()
                    .px(px(28.))
                    .pt(px(21.))
                    .flex_shrink_0()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(740.))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div().text_xs().text_color(rgb(MUTED)).truncate().child(
                                    self.knowledge.page["path"]
                                        .as_str()
                                        .unwrap_or("")
                                        .to_owned(),
                                ),
                            )
                            .child(
                                div()
                                    .text_size(px(25.))
                                    .line_height(px(32.))
                                    .truncate()
                                    .font_weight(FontWeight::BOLD)
                                    .child(
                                        self.knowledge.page["title"]
                                            .as_str()
                                            .unwrap_or("Untitled")
                                            .to_owned(),
                                    ),
                            ),
                    ),
            )
            .when_some(edit.grid.as_ref(), |v, grid| {
                v.child(self.note_table_grid(grid, cx))
            })
            .when(edit.link_selection.is_some(), |column| {
                column.child(self.note_link_bar(cx))
            })
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .overflow_hidden()
                    .when(edit.mode != Mode::Preview, |row| {
                        row.child(self.note_source(cx))
                    })
                    .when(edit.mode == Mode::Split, |row| {
                        row.child(div().w(px(1.)).h_full().bg(rgb(BORDER)))
                    })
                    .when_some(edit.preview.as_ref(), |row, preview| {
                        row.child(self.note_preview_view(preview, cx))
                    })
                    .children(self.note_menu_view(cx)),
            )
    }
}
