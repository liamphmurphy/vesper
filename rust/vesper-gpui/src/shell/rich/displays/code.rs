use super::*;
use crate::shell::rich::frame::ink as rgb;
use vesper_client_markdown::highlight::{HlHighlightedLine, hl_highlight_code};

pub(in crate::shell::rich) fn code_group(
    base: Div,
    v: &data::RbCodeGroupSpec,
    state: &Entity<State>,
    s: &State,
) -> Div {
    let Some(tab) = v.tabs.get(s.index).or_else(|| v.tabs.first()) else {
        return base;
    };
    let language = tab.language.as_deref().map(language_label);
    let count = v.tabs.len();
    let files = format!("{count} {}", if count == 1 { "file" } else { "files" });
    let subtitle = language.map_or_else(|| files.clone(), |lang| format!("{lang} · {files}"));
    let line_count = tab.code.split('\n').count();
    let highlighted: Vec<_> = tab
        .highlighted_lines
        .iter()
        .copied()
        .filter(|n| *n > 0 && *n as usize <= line_count)
        .collect();
    let annotation = line_summary(&highlighted)
        .into_iter()
        .chain(tab.note.clone())
        .collect::<Vec<_>>()
        .join(" · ");
    base.child(
        card_header(v.title.as_deref().unwrap_or("Code group"), Some(subtitle)).child(
            segment_bar().children(v.tabs.iter().enumerate().map(|(i, file)| {
                segment(
                    ("code-tab", i),
                    file.label.clone(),
                    file.id == tab.id,
                    state,
                    move |s| s.index = i,
                )
            })),
        ),
    )
    .child(CodeLines {
        code: tab.code.clone(),
        language: tab.language.clone(),
        highlighted: highlighted.clone(),
    })
    .child(
        card_footer()
            .child(div().flex_1().min_w_0().child(muted(annotation)))
            .child(copy("code-file", "Copy file", tab.code.clone()).label("Copy file"))
            .child(copy("code-all", "Copy all", all_code(&v.tabs)).label("Copy all")),
    )
}

fn language_label(language: &str) -> String {
    match language {
        "typescript" => "TypeScript".into(),
        "javascript" => "JavaScript".into(),
        "tsx" | "jsx" | "json" | "html" | "css" | "scss" | "sql" | "toml" | "yaml" => {
            language.to_ascii_uppercase()
        }
        "shellscript" => "Shell".into(),
        language => {
            let mut chars = language.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().to_string() + chars.as_str())
                .unwrap_or_default()
        }
    }
}

fn all_code(tabs: &[data::RbCodeGroupTab]) -> String {
    tabs.iter()
        .map(|tab| format!("// {}\n{}", tab.label, tab.code))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn line_summary(lines: &[u32]) -> Option<String> {
    let ranges: Vec<_> = lines
        .chunk_by(|a, b| a.checked_add(1) == Some(*b))
        .map(|range| match range {
            [line] => line.to_string(),
            [first, .., last] => format!("{first}–{last}"),
            [] => unreachable!(),
        })
        .collect();
    (!ranges.is_empty()).then(|| {
        format!(
            "{} {}",
            if lines.len() == 1 { "Line" } else { "Lines" },
            ranges.join(", ")
        )
    })
}

#[derive(IntoElement)]
struct CodeLines {
    code: String,
    language: Option<String>,
    highlighted: Vec<u32>,
}

impl RenderOnce for CodeLines {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let mut key = DefaultHasher::new();
        (&self.code, &self.language).hash(&mut key);
        let key = key.finish() as usize;
        let styled = window.use_keyed_state(("code-tokens", key), cx, |_, _| {
            self.language
                .as_ref()
                .and_then(|lang| hl_highlight_code(self.code.clone(), lang.clone()))
        });
        let styled = styled.read(cx).as_deref().unwrap_or_default();
        let digits = self.code.split('\n').count().to_string().len();
        code_panel().child(style::contain_scroll(
            ("scroll-code-lines", key),
            div()
                .id(("code-lines", key))
                .max_h(px(410.))
                .overflow_scroll()
                .children(self.code.split('\n').enumerate().map(|(i, line)| {
                    let highlighted = self.highlighted.binary_search(&((i + 1) as u32)).is_ok();
                    let line = line.strip_suffix('\r').unwrap_or(line);
                    let styles = styled
                        .get(i)
                        .map(|tokens| token_styles(line, tokens))
                        .unwrap_or_default();
                    div()
                        .flex()
                        .gap(px(10.))
                        .min_h(px(23.))
                        .px(px(10.))
                        .py(px(1.))
                        .border_l_2()
                        .border_color(gpui::transparent_black())
                        .when(highlighted, |d| {
                            d.bg(rgb(hig::BLUE).opacity(0.15))
                                .border_color(rgb(hig::BLUE))
                        })
                        .child(
                            div()
                                .flex_none()
                                .w(px((digits as f32 * 8.).max(25.)))
                                .text_right()
                                .text_color(rgb(MUTED))
                                .child((i + 1).to_string()),
                        )
                        .child(
                            div()
                                .whitespace_nowrap()
                                .child(StyledText::new(line.to_owned()).with_highlights(styles)),
                        )
                })),
        ))
    }
}

pub(in crate::shell) fn token_styles(
    line: &str,
    styled: &HlHighlightedLine,
) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    let dark = crate::shell::palette::dark();
    let mut offset = 0;
    styled
        .tokens
        .iter()
        .filter_map(|token| {
            let start = offset;
            offset += token.content.len();
            let end = offset.min(line.len());
            if start >= end || !line.is_char_boundary(start) || !line.is_char_boundary(end) {
                return None;
            }
            let color = if dark { &token.dark } else { &token.light };
            let hex = color.as_deref()?.strip_prefix('#')?;
            Some((
                start..end,
                HighlightStyle {
                    color: Some(gpui::rgb(u32::from_str_radix(hex, 16).ok()?).into()),
                    ..Default::default()
                },
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_all_keeps_file_order_and_whitespace() {
        let v = data::parse_rb_code_group(r#"{"files":[{"path":"a.ts","code":"  é\n","highlight":[1,3]},{"path":"b.ts","code":"\n\tlast"}]}"#.into()).unwrap();
        assert_eq!(all_code(&v.tabs), "// a.ts\n  é\n\n\n// b.ts\n\n\tlast");
        assert_eq!(
            line_summary(&v.tabs[0].highlighted_lines).as_deref(),
            Some("Lines 1, 3")
        );
        assert_eq!(line_summary(&[2, 3, 4, 8]).as_deref(), Some("Lines 2–4, 8"));
        assert_eq!(line_summary(&[]), None);
    }
}
