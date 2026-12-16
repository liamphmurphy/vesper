//! Use the same token ranges as the Mac editor. The underlying buffer stays
//! Markdown so selection, IME and undo never have to round-trip through HTML.
use super::*;
use crate::shell::style as hig;
use gpui_component::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter, Rope,
};
use std::ops::Range;
use vesper_client_knowledge::editor::{
    syntax::{self, SyntaxKind},
    utf16::Utf16Range,
};

pub(super) fn state(text: String, w: &mut Window, cx: &mut Context<EditorState>) -> EditorState {
    let mut state = EditorState::new(w, cx)
        .language("vesper-markdown")
        .line_number(false)
        .folding(false)
        .soft_wrap(true)
        .smart_indent(false)
        .active_line_only_when_focused(true)
        .default_value(text);
    state.set_highlighter_factory(std::rc::Rc::new(|_| Some(Box::<Markdown>::default())), cx);
    state
}
#[derive(Default)]
struct Markdown(Vec<(Range<usize>, HighlightStyle)>);

fn paint(text: &str) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut runs = Vec::new();
    if text.len() <= 2_000_000 {
        let mut offsets = Vec::with_capacity(text.len() + 1);
        for (offset, c) in text.char_indices() {
            offsets.push(offset);
            if c.len_utf16() == 2 {
                offsets.push(offset)
            }
        }
        offsets.push(text.len());
        let bytes = |r: Utf16Range| offsets[r.location]..offsets[r.location + r.length];
        for token in syntax::scan(text) {
            use SyntaxKind::*;
            let mut style = HighlightStyle::default();
            match token.kind {
                Bold | Heading { .. } => style.font_weight = Some(FontWeight::BOLD),
                Italic => style.font_style = Some(FontStyle::Italic),
                BoldItalic => {
                    style.font_weight = Some(FontWeight::BOLD);
                    style.font_style = Some(FontStyle::Italic)
                }
                WikiLink { .. } | Embed { .. } | Tag { .. } => {
                    style.color = Some(rgb(hig::BLUE).into())
                }
                Strikethrough
                | ListItem {
                    checked: Some(true),
                    ..
                } => {
                    style.strikethrough = Some(StrikethroughStyle {
                        thickness: px(1.),
                        color: None,
                    });
                    style.color = Some(rgb(MUTED).into());
                }
                InlineCode | FencedCodeBlock { .. } => {
                    style.color = Some(rgb(hig::ORANGE).into());
                    style.background_color = Some(rgb(hig::LINE).into());
                }
                Frontmatter | BlockId { .. } | Blockquote { .. } => {
                    style.color = Some(rgb(MUTED).into())
                }
                ListItem { .. } => {}
            }
            runs.push((bytes(token.content_range), style));
            for marker in token.syntax_ranges {
                runs.push((bytes(marker), rgb(hig::SOFT).into()))
            }
        }
    }
    combine_highlights([(0..text.len(), HighlightStyle::default())], runs).collect()
}

impl InputHighlighter for Markdown {
    fn language(&self) -> SharedString {
        "vesper-markdown".into()
    }
    fn update(
        &mut self,
        _: Option<InputEdit>,
        text: &Rope,
        _: bool,
        _: &mut Window,
        _: &mut Context<EditorState>,
    ) {
        self.0 = paint(&text.to_string())
    }
    fn styles(
        &self,
        range: &Range<usize>,
        _: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let start = self.0.partition_point(|(r, _)| r.end <= range.start);
        self.0[start..]
            .iter()
            .take_while(|(r, _)| r.start < range.end)
            .map(|(r, style)| (r.start.max(range.start)..r.end.min(range.end), *style))
            .collect()
    }
    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        vec![]
    }
}

#[cfg(test)]
#[test]
fn styles_match_utf8_after_emoji_and_nested_markup() {
    let text = "🥑 **bold**\n## Title\n- [x] [[Another page]]";
    let spans = paint(text);
    let mut end = 0;
    for (r, _) in &spans {
        assert_eq!(end, r.start);
        assert!(text.get(r.clone()).is_some());
        end = r.end;
    }
    assert_eq!(end, text.len());
    assert!(
        spans
            .iter()
            .any(|(r, s)| text[r.clone()].contains("bold")
                && s.font_weight == Some(FontWeight::BOLD))
    );
}
