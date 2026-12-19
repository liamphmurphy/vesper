use super::*;
use crate::shell::rich::frame::ink as rgb;
use comparisons::{
    RbDiffLine as Line, RbDiffLineKind as Kind, RbDiffMode, RbDiffSpec, rb_diff_side_by_side_pairs,
};

pub(in crate::shell::rich) fn diff(
    base: Div,
    v: &RbDiffSpec,
    source: &str,
    state: &Entity<State>,
    s: &State,
) -> Div {
    let prose = v.mode == RbDiffMode::Prose;
    let mode = s.cursor.unwrap_or(if prose { 0 } else { 2 });
    let header = card_header(
        v.title.as_deref().unwrap_or("Diff"),
        v.filename.clone().or_else(|| v.language.clone()),
    )
    .child(
        segment_bar().children(["Words", "Split", "Unified"].into_iter().enumerate().map(
            |(i, label)| {
                segment(("diff-mode", i), label, mode == i, state, move |s| {
                    s.cursor = Some(i)
                })
            },
        )),
    );
    let (copy_label, copy_value) = diff_copy(source);
    let prose_words = prose && mode == 0;
    let body = match mode {
        0 => {
            let pairs = rb_diff_side_by_side_pairs(v.lines.clone());
            let panel = if prose_words {
                inset_panel()
                    .p(px(16.))
                    .font_family("Georgia")
                    .text_size(px(21.))
                    .line_height(px(37.))
            } else {
                code_panel().px(px(10.))
            };
            panel.child(style::contain_scroll(
                "scroll-diff-words",
                div()
                    .id("diff-words")
                    .max_h(px(410.))
                    .overflow_y_scroll()
                    .children(pairs.iter().map(|p| {
                        let (text, styles) = word_comparison(p.left.as_ref(), p.right.as_ref());
                        div()
                            .min_h(px(if prose_words { 37. } else { 22. }))
                            .child(StyledText::new(text).with_highlights(styles))
                    })),
            ))
        }
        1 => {
            let pairs = rb_diff_side_by_side_pairs(v.lines.clone());
            let panel = |name: &str, after: bool| {
                inset_panel()
                    .flex_basis(relative(0.47))
                    .flex_grow_1()
                    .min_w(px(175.))
                    .max_w_full()
                    .child(muted(name.to_owned()).px(px(16.)).py(px(12.)))
                    .child(style::contain_scroll(
                        if after {
                            "scroll-diff-after"
                        } else {
                            "scroll-diff-before"
                        },
                        div()
                            .id(if after { "diff-after" } else { "diff-before" })
                            .overflow_x_scroll()
                            .font_family(if prose { "Georgia" } else { "Menlo" })
                            .text_size(px(if prose { 19. } else { 12. }))
                            .line_height(px(if prose { 29. } else { 22. }))
                            .children(pairs.iter().map(|p| {
                                let line = if after {
                                    p.right.as_ref()
                                } else {
                                    p.left.as_ref()
                                };
                                line_row(line, if after { Gutter::New } else { Gutter::Old }, prose)
                            })),
                    ))
            };
            div().child(style::contain_scroll(
                "scroll-diff-split",
                div()
                    .id("diff-split")
                    .max_h(px(410.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_wrap()
                    .items_start()
                    .gap(px(7.))
                    .child(panel("Before", false))
                    .child(panel("After", true)),
            ))
        }
        _ => code_panel().child(style::contain_scroll(
            "scroll-diff-unified",
            div()
                .id("diff-unified")
                .max_h(px(410.))
                .overflow_scroll()
                .children(
                    v.lines
                        .iter()
                        .map(|line| line_row(Some(line), Gutter::Both, false)),
                ),
        )),
    };
    base.child(header).child(body).child(
        card_footer()
            .child(pill(line_count(v.deletions, "−"), hig::RED))
            .child(pill(line_count(v.additions, "+"), hig::GREEN))
            .child(div().flex_1())
            .child(copy("diff-result", copy_label, copy_value).label(copy_label)),
    )
}

fn line_count(count: u32, sign: &str) -> String {
    format!(
        "{sign} {count} {}",
        if count == 1 { "line" } else { "lines" }
    )
}

fn diff_copy(source: &str) -> (&'static str, String) {
    if source.trim_start().starts_with('{')
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(source.trim())
    {
        if let Some(patch) = value
            .get("diff")
            .and_then(|v| v.as_str())
            .or_else(|| value.get("patch").and_then(|v| v.as_str()))
        {
            return ("Copy patch", patch.to_owned());
        }
        if let Some(result) = value.get("after").and_then(|v| v.as_str()) {
            return ("Copy result", result.to_owned());
        }
    }
    ("Copy patch", source.to_owned())
}

#[derive(Clone, Copy)]
enum Gutter {
    Old,
    New,
    Both,
}

fn line_row(line: Option<&Line>, gutter: Gutter, prose: bool) -> Div {
    let row = div()
        .flex()
        .items_start()
        .min_h(px(if prose { 31. } else { 24. }))
        .gap(px(8.))
        .px(px(if prose { 16. } else { 10. }))
        .py(px(1.));
    let Some(line) = line else { return row };
    let (symbol, background, foreground) = match line.kind {
        Kind::Added => ("+", hig::POSITIVE, hig::GREEN),
        Kind::Removed => ("−", hig::NEGATIVE, hig::RED),
        Kind::HunkHeader => ("", hig::SELECTED, hig::BLUE),
        Kind::Context => ("", hig::SUNKEN, TEXT),
    };
    let number = |n: Option<i64>| {
        div()
            .flex_none()
            .min_w(px(25.))
            .text_right()
            .text_size(px(11.))
            .text_color(rgb(MUTED))
            .child(n.map(|x| x.to_string()).unwrap_or_default())
    };
    let color = rgb(foreground);
    let mut offset = 0;
    let spans = line.word_spans.iter().filter_map(|span| {
        let start = offset;
        offset += span.text.len();
        span.changed.then_some((
            start..offset,
            HighlightStyle {
                background_color: Some(color.opacity(0.18).into()),
                font_weight: Some(FontWeight::SEMIBOLD),
                ..Default::default()
            },
        ))
    });
    row.bg(rgb(background))
        .text_color(color)
        .when(!prose, |d| {
            d.whitespace_nowrap()
                .when(matches!(gutter, Gutter::Old | Gutter::Both), |d| {
                    d.child(number(line.old_line))
                })
                .when(matches!(gutter, Gutter::New | Gutter::Both), |d| {
                    d.child(number(line.new_line))
                })
                .child(div().w(px(10.)).flex_none().child(symbol))
        })
        .child(
            div()
                .min_w_0()
                .child(StyledText::new(line.text.clone()).with_highlights(spans)),
        )
}

fn word_comparison(
    left: Option<&Line>,
    right: Option<&Line>,
) -> (String, Vec<(std::ops::Range<usize>, HighlightStyle)>) {
    if let Some(context) = left.or(right)
        && matches!(context.kind, Kind::Context | Kind::HunkHeader)
    {
        return (context.text.clone(), Vec::new());
    }
    let mut text = String::new();
    let mut styles = Vec::new();
    let mut push = |part: &str, tone: Option<u32>| {
        let start = text.len();
        text.push_str(part);
        if let Some(tone) = tone
            && !part.is_empty()
        {
            let color: Hsla = rgb(tone).into();
            styles.push((
                start..text.len(),
                HighlightStyle {
                    color: Some(color),
                    background_color: Some(color.opacity(0.17)),
                    strikethrough: (tone == hig::RED).then_some(StrikethroughStyle {
                        thickness: px(1.),
                        color: Some(color),
                    }),
                    underline: (tone == hig::GREEN).then_some(UnderlineStyle {
                        thickness: px(1.),
                        color: Some(color),
                        wavy: false,
                    }),
                    ..Default::default()
                },
            ));
        }
    };
    match (left, right) {
        (Some(old), Some(new)) if !old.word_spans.is_empty() && !new.word_spans.is_empty() => {
            let mut old = old.word_spans.iter().peekable();
            let mut new = new.word_spans.iter().peekable();
            loop {
                let deleted = old.next_if(|span| span.changed);
                let added = new.next_if(|span| span.changed);
                if let Some(span) = deleted {
                    push(&span.text, Some(hig::RED));
                }
                if let Some(span) = added {
                    if deleted.is_some() {
                        push(" ", None);
                    }
                    push(&span.text, Some(hig::GREEN));
                }
                match (old.next(), new.next()) {
                    (None, None) => break,
                    (Some(s), _) | (None, Some(s)) => push(&s.text, None),
                }
            }
        }
        (old, new) => {
            if let Some(old) = old {
                push(&old.text, Some(hig::RED));
            }
            if let Some(new) = new {
                if old.is_some() {
                    push(" ", None);
                }
                push(&new.text, Some(hig::GREEN));
            }
        }
    }
    (text, styles)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_comparison_shows_shared_context_once_and_marks_utf8_edits() {
        let v = comparisons::parse_rb_diff(
            r#"{"before":"Keep café and tea","after":"Keep cocoa and chai","mode":"prose"}"#.into(),
            None,
        )
        .unwrap();
        let (text, styles) = word_comparison(v.lines.first(), v.lines.get(1));
        assert_eq!(text, "Keep café cocoa and tea chai");
        let edited: Vec<_> = styles
            .iter()
            .map(|(range, _)| &text[range.clone()])
            .collect();
        assert_eq!(edited, ["café", "cocoa", "tea", "chai"]);
        assert!(styles[0].1.strikethrough.is_some());
        assert!(styles[1].1.underline.is_some());
    }

    #[test]
    fn copy_uses_full_result_when_available_and_patch_otherwise() {
        assert_eq!(
            diff_copy(r#"{"before":"a","after":"b\n"}"#),
            ("Copy result", "b\n".into())
        );
        assert_eq!(
            diff_copy(r#"{"patch":"-a\n+b"}"#),
            ("Copy patch", "-a\n+b".into())
        );
        assert_eq!(diff_copy("-a\n+b\n"), ("Copy patch", "-a\n+b\n".into()));
    }
}
