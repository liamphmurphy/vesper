use super::*;
use crate::shell::style as hig;
use gpui_component::{Icon, Selectable};

#[derive(Clone, Copy)]
pub(in crate::shell::knowledge) enum Tool {
    Undo,
    Redo,
    Prefix(&'static str),
    Wrap(&'static str),
    Block(&'static str),
    Link,
    Find,
    Save,
    View(Mode),
    Copy,
}

const TABLE: &str = "\n| Column 1 | Column 2 | Column 3 |\n| --- | --- | --- |\n|  |  |  |\n";

impl Tool {
    pub(super) fn transform(self, text: &str, range: Utf16Range) -> Option<EditResult> {
        Some(match self {
            Self::Prefix(prefix) => formatting::toggle_line_prefix(text, range, prefix),
            Self::Wrap(marker) => formatting::wrap_or_toggle(text, range, marker, marker),
            Self::Block(block) => formatting::insert_block(text, range, block),
            _ => return None,
        })
    }
}

impl Workspace {
    pub(in crate::shell::knowledge) fn note_tool(
        &mut self,
        tool: Tool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = self.knowledge.editor.clone();
        self.dismiss_note_menu(cx);
        self.knowledge.edit.link_selection = None;
        self.knowledge.edit.grid = None;
        match tool {
            Tool::Undo | Tool::Redo => {
                let redo = matches!(tool, Tool::Redo);
                if !self.step_note_history(redo, w, cx) {
                    let focus = editor.focus_handle(cx);
                    focus.focus(w, cx);
                    if redo {
                        focus.dispatch_action(&gpui_component::input::Redo, w, cx);
                    } else {
                        focus.dispatch_action(&gpui_component::input::Undo, w, cx);
                    }
                }
            }
            Tool::View(mode) => {
                self.knowledge.edit.mode = mode;
                self.refresh_note_preview(cx);
                if mode != Mode::Preview {
                    editor.focus_handle(cx).focus(w, cx);
                }
            }
            Tool::Copy => {
                let text = editor.read(cx).value().to_string();
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            Tool::Find => {
                if self.knowledge.edit.mode == Mode::Preview {
                    self.knowledge.edit.mode = Mode::Edit;
                    self.knowledge.edit.preview = None;
                }
                editor.update(cx, |editor, cx| editor.open_search(false, cx));
            }
            Tool::Link => {
                self.knowledge.edit.link_selection = Some(editor.read(cx).selected_range());
                self.knowledge.edit.url.update(cx, |state, cx| {
                    state.set_value("https://", w, cx);
                    state.focus(w, cx);
                    state.select_all(w, cx);
                });
            }
            Tool::Save => {
                if self.knowledge.dirty && !self.knowledge.saving {
                    self.save_note(w, cx);
                }
            }
            _ => {
                if self.note_transform(w, cx, |text, range| tool.transform(text, range))
                    && matches!(tool, Tool::Block(TABLE))
                {
                    let caret = editor.read(cx).cursor();
                    self.edit_note_table(caret.saturating_sub(TABLE.len()) + 1, w, cx);
                }
            }
        }
        cx.notify();
    }

    fn finish_note_link(&mut self, apply: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(bytes) = self.knowledge.edit.link_selection.take() else {
            return;
        };
        let url = self.knowledge.edit.url.read(cx).value();
        if apply && !url.trim().is_empty() && url.trim() != "https://" {
            self.note_transform(w, cx, |text, _| {
                text.get(bytes.clone())?;
                Some(formatting::apply_link(text, selection(text, bytes), &url))
            });
        }
        self.knowledge.editor.focus_handle(cx).focus(w, cx);
        cx.notify();
    }

    pub(super) fn note_link_bar(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .bg(rgb(SURFACE))
            .border_b_1()
            .border_color(rgb(BORDER))
            .capture_action(cx.listener(|this, _: &Enter, w, cx| {
                cx.stop_propagation();
                this.finish_note_link(true, w, cx);
            }))
            .capture_action(cx.listener(|this, _: &Escape, w, cx| {
                cx.stop_propagation();
                this.finish_note_link(false, w, cx);
            }))
            .child(
                div().min_w_0().flex_1().max_w(px(320.)).child(
                    Input::new(&self.knowledge.edit.url)
                        .small()
                        .aria_label("Link destination"),
                ),
            )
            .child(
                Button::new("note-link-apply")
                    .small()
                    .primary()
                    .label("Apply")
                    .on_click(cx.listener(|this, _, w, cx| this.finish_note_link(true, w, cx))),
            )
            .child(
                Button::new("note-link-cancel")
                    .small()
                    .ghost()
                    .icon(IconName::Close)
                    .tooltip("Cancel")
                    .on_click(cx.listener(|this, _, w, cx| this.finish_note_link(false, w, cx))),
            )
    }

    pub(super) fn note_format_bar(&self, cx: &mut Context<Self>) -> Div {
        use Tool::*;
        let mode = self.knowledge.edit.mode;
        let button = |icon: Glyph, title: &'static str, command: Tool| {
            let active = matches!(command, View(m) if m == mode)
                || (matches!(command, Link) && self.knowledge.edit.link_selection.is_some());
            Button::new(title)
                .ghost()
                .small()
                .compact()
                .w(px(24.))
                .h(px(24.))
                .flex_shrink_0()
                .icon(Icon::new(icon).size(px(14.)))
                .text_color(rgb(if active { TEXT } else { MUTED }))
                .selected(active)
                .tooltip(title)
                .on_click(cx.listener(move |this, _, w, cx| this.note_tool(command, w, cx)))
        };
        let separator = || {
            div()
                .flex_shrink_0()
                .w(px(1.))
                .h(px(14.))
                .mx(px(2.))
                .bg(rgb(BORDER))
        };
        let mac = cfg!(target_os = "macos");
        let mut row = div()
            .id("note-tools")
            .flex_1()
            .min_w_0()
            .overflow_x_scroll()
            .flex()
            .items_center()
            .gap(px(3.));
        let bar = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .flex_shrink_0()
            .min_h(px(36.))
            .py(px(5.))
            .px(px(12.))
            .bg(rgb(SURFACE))
            .border_b_1()
            .border_color(rgb(BORDER));
        if mode != Mode::Preview {
            row = row
                .child(button(
                    Glyph::Undo2,
                    if mac { "Undo  ⌘Z" } else { "Undo  Ctrl+Z" },
                    Undo,
                ))
                .child(button(
                    Glyph::Redo2,
                    if mac { "Redo  ⇧⌘Z" } else { "Redo  Ctrl+Y" },
                    Redo,
                ))
                .child(separator())
                .child(button(Glyph::Heading1, "Heading 1", Prefix("# ")))
                .child(button(Glyph::Heading2, "Heading 2", Prefix("## ")))
                .child(button(Glyph::Heading3, "Heading 3", Prefix("### ")))
                .child(separator())
                .child(button(
                    Glyph::Bold,
                    if mac { "Bold  ⌘B" } else { "Bold  Ctrl+B" },
                    Wrap("**"),
                ))
                .child(button(
                    Glyph::Italic,
                    if mac {
                        "Italic  ⌘I"
                    } else {
                        "Italic  Ctrl+I"
                    },
                    Wrap("*"),
                ))
                .child(button(
                    Glyph::Strikethrough,
                    if mac {
                        "Strikethrough  ⇧⌘X"
                    } else {
                        "Strikethrough  Ctrl+Shift+X"
                    },
                    Wrap("~~"),
                ))
                .child(button(
                    Glyph::CodeXml,
                    if mac {
                        "Inline code  ⌘E"
                    } else {
                        "Inline code  Ctrl+E"
                    },
                    Wrap("`"),
                ))
                .child(button(
                    Glyph::Link,
                    if mac {
                        "Insert link  ⌥⌘K"
                    } else {
                        "Insert link  Ctrl+Alt+K"
                    },
                    Link,
                ))
                .child(separator())
                .child(button(Glyph::List, "Bulleted list", Prefix("- ")))
                .child(button(Glyph::ListOrdered, "Numbered list", Prefix("1. ")))
                .child(button(Glyph::ListTodo, "Checklist", Prefix("- [ ] ")))
                .child(button(Glyph::TextQuote, "Quote", Prefix("> ")))
                .child(button(Glyph::Braces, "Code block", Block("\n```\n\n```\n")))
                .child(button(Glyph::Table, "Insert table", Block(TABLE)))
                .child(button(Glyph::Minus, "Divider", Block("\n---\n")));
        }
        let k = &self.knowledge;
        let (status, color) = if k.saving {
            ("Saving…", MUTED)
        } else if k.conflict.is_some() {
            ("Conflict", hig::ORANGE)
        } else if k.dirty {
            ("Unsaved", hig::ORANGE)
        } else {
            ("Saved", hig::GREEN)
        };
        bar.child(row)
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .gap_1()
                    .child(div().size(px(6.)).bg(rgb(color)).rounded_full())
                    .child(status),
            )
            .child(button(Glyph::Copy, "Copy Markdown", Copy))
            .child(button(
                Glyph::Search,
                if mac {
                    "Find in page  ⌘F"
                } else {
                    "Find in page  Ctrl+F"
                },
                Find,
            ))
            .child(separator())
            .child(button(Glyph::Pencil, "Edit Markdown", View(Mode::Edit)))
            .child(button(
                Glyph::Columns2,
                "Live preview beside editor",
                View(Mode::Split),
            ))
            .child(button(Glyph::Eye, "Preview", View(Mode::Preview)))
            .child(
                Button::new("save-page")
                    .small()
                    .label("Save")
                    .disabled(k.saving || !k.dirty || k.conflict.is_some())
                    .on_click(cx.listener(|ws, _, w, cx| ws.note_tool(Save, w, cx))),
            )
    }
}
