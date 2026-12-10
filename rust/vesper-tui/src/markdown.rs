//! Renders `vesper_client::markdown` AST + `syntect` syntax highlighting into `ratatui` lines.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use vesper_client::markdown::highlight::hl_highlight_code;
use vesper_client::markdown::{MdBlock, MdInline, parse_markdown};

use crate::theme;

/// Renders a markdown string into styled `ratatui` lines using `vesper-client`'s `comrak` parser
/// and `syntect` highlighter.
pub fn render_markdown_lines(markdown: &str, max_width: usize) -> Vec<Line<'static>> {
    let doc = parse_markdown(markdown.to_string(), true, Vec::new());
    let mut out = Vec::new();
    for (idx, block) in doc.blocks.iter().enumerate() {
        if idx > 0 {
            out.push(Line::default());
        }
        render_block(block, "", max_width.max(20), &mut out);
    }
    if out.is_empty() && !markdown.trim().is_empty() {
        for raw in markdown.lines() {
            out.push(Line::from(Span::styled(
                raw.to_string(),
                Style::default().fg(theme::INK_BODY),
            )));
        }
    }
    out
}

fn render_block(block: &MdBlock, indent: &str, max_width: usize, out: &mut Vec<Line<'static>>) {
    match block {
        MdBlock::Paragraph { inlines } => {
            let mut spans = Vec::new();
            if !indent.is_empty() {
                spans.push(Span::styled(
                    indent.to_string(),
                    Style::default().fg(theme::INK_SECONDARY),
                ));
            }
            push_inlines(inlines, Style::default().fg(theme::INK_BODY), &mut spans);
            push_wrapped_spans(spans, indent, max_width, out);
        }
        MdBlock::Heading { level, inlines } => {
            let prefix = "#".repeat((*level).clamp(1, 6) as usize);
            let style = Style::default()
                .fg(if *level <= 2 {
                    theme::ACCENT_BRIGHT
                } else {
                    theme::INK_PRIMARY
                })
                .add_modifier(Modifier::BOLD);
            let mut spans = vec![Span::styled(format!("{indent}{prefix} "), style)];
            push_inlines(inlines, style, &mut spans);
            out.push(Line::from(spans));
        }
        MdBlock::Blockquote { blocks } => {
            let quote_indent = format!("{indent}│ ");
            for b in blocks {
                render_block(b, &quote_indent, max_width, out);
            }
        }
        MdBlock::List { list } => {
            for (idx, item) in list.items.iter().enumerate() {
                let marker = match item.checked {
                    Some(true) => "[x] ".to_string(),
                    Some(false) => "[ ] ".to_string(),
                    None if list.ordered => format!("{}. ", list.start + idx as i64),
                    None => "• ".to_string(),
                };
                let first_indent = format!("{indent}{marker}");
                let cont_indent = format!("{indent}{}", " ".repeat(marker.len()));
                for (b_idx, b) in item.blocks.iter().enumerate() {
                    let cur = if b_idx == 0 {
                        &first_indent
                    } else {
                        &cont_indent
                    };
                    render_block(b, cur, max_width, out);
                }
            }
        }
        MdBlock::Code { info, code } => {
            if let Some(rich) = crate::rich_blocks::try_render_rich_block(info, code, indent) {
                out.extend(rich);
                return;
            }
            let lang = info
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            let header = if lang.is_empty() {
                format!("{indent}┌─ code ")
            } else {
                format!("{indent}┌─ {lang} ")
            };
            out.push(Line::from(Span::styled(
                header,
                Style::default()
                    .bg(theme::BG_CODE_HEADER)
                    .fg(theme::SKY)
                    .add_modifier(Modifier::BOLD),
            )));
            if let Some(highlighted) = hl_highlight_code(code.clone(), lang) {
                for line in highlighted {
                    let mut spans = vec![Span::styled(
                        format!("{indent}│ "),
                        Style::default().bg(theme::BG_CODE).fg(theme::BORDER_SUBTLE),
                    )];
                    for tok in line.tokens {
                        let style = tok
                            .dark
                            .as_deref()
                            .and_then(parse_hex_color)
                            .map(|c| Style::default().bg(theme::BG_CODE).fg(c))
                            .unwrap_or_else(|| {
                                Style::default().bg(theme::BG_CODE).fg(theme::INK_BODY)
                            });
                        spans.push(Span::styled(tok.content, style));
                    }
                    out.push(Line::from(spans));
                }
            } else {
                for raw in code.lines() {
                    out.push(Line::from(vec![
                        Span::styled(
                            format!("{indent}│ "),
                            Style::default().bg(theme::BG_CODE).fg(theme::BORDER_SUBTLE),
                        ),
                        Span::styled(
                            raw.to_string(),
                            Style::default().bg(theme::BG_CODE).fg(theme::ACCENT_SOFT),
                        ),
                    ]));
                }
            }
            out.push(Line::from(Span::styled(
                format!("{indent}└─"),
                Style::default().fg(theme::BORDER_SUBTLE),
            )));
        }
        MdBlock::Math { tex } => {
            out.push(Line::from(Span::styled(
                format!("{indent}$$ {tex} $$"),
                Style::default().fg(theme::ACCENT_BRIGHT),
            )));
        }
        MdBlock::Html { html } => {
            for raw in html.lines() {
                out.push(Line::from(Span::styled(
                    format!("{indent}{raw}"),
                    Style::default().fg(theme::INK_MUTED),
                )));
            }
        }
        MdBlock::ThematicBreak => {
            out.push(Line::from(Span::styled(
                format!("{indent}{}", "─".repeat(max_width.min(60))),
                Style::default().fg(theme::BORDER_HAIRLINE),
            )));
        }
        MdBlock::Table { table } => {
            let header_cells: Vec<String> = table
                .header
                .iter()
                .map(|cell| flatten_inlines(cell))
                .collect();
            out.push(Line::from(Span::styled(
                format!("{indent}| {} |", header_cells.join(" | ")),
                Style::default()
                    .bg(theme::BG_CODE_HEADER)
                    .fg(theme::INK_PRIMARY)
                    .add_modifier(Modifier::BOLD),
            )));
            for row in &table.rows {
                let cells: Vec<String> = row.iter().map(|cell| flatten_inlines(cell)).collect();
                out.push(Line::from(Span::styled(
                    format!("{indent}| {} |", cells.join(" | ")),
                    Style::default().fg(theme::INK_BODY),
                )));
            }
        }
    }
}

fn push_inlines(inlines: &[MdInline], base: Style, out: &mut Vec<Span<'static>>) {
    for inline in inlines {
        match inline {
            MdInline::Text { text } => out.push(Span::styled(text.clone(), base)),
            MdInline::Emphasis { children } => {
                push_inlines(children, base.add_modifier(Modifier::ITALIC), out);
            }
            MdInline::Strong { children } => {
                push_inlines(
                    children,
                    base.fg(theme::INK_PRIMARY).add_modifier(Modifier::BOLD),
                    out,
                );
            }
            MdInline::Strikethrough { children } => {
                push_inlines(children, base.add_modifier(Modifier::CROSSED_OUT), out);
            }
            MdInline::Code { code } => {
                out.push(Span::styled(
                    format!("`{code}`"),
                    base.bg(theme::BG_PILL).fg(theme::ACCENT_SOFT),
                ));
            }
            MdInline::Math { tex } => {
                out.push(Span::styled(
                    format!("${tex}$"),
                    base.fg(theme::ACCENT_BRIGHT),
                ));
            }
            MdInline::Link { url, children, .. } => {
                let label = flatten_inlines(children);
                let text = if label.is_empty() || label == *url {
                    url.clone()
                } else {
                    format!("{label} ({url})")
                };
                out.push(Span::styled(
                    text,
                    base.fg(theme::SKY).add_modifier(Modifier::UNDERLINED),
                ));
            }
            MdInline::Image { alt, url, .. } => {
                out.push(Span::styled(
                    format!("[image: {alt} ({url})]"),
                    base.fg(theme::INK_MUTED),
                ));
            }
            MdInline::LineBreak => {
                out.push(Span::raw("\n".to_string()));
            }
            MdInline::FootnoteReference { number } => {
                out.push(Span::styled(format!("[^{number}]"), base.fg(theme::SKY)));
            }
            MdInline::Html { html } => {
                out.push(Span::styled(html.clone(), base.fg(theme::INK_MUTED)));
            }
        }
    }
}

fn flatten_inlines(inlines: &[MdInline]) -> String {
    let mut s = String::new();
    for inline in inlines {
        match inline {
            MdInline::Text { text } => s.push_str(text),
            MdInline::Emphasis { children }
            | MdInline::Strong { children }
            | MdInline::Strikethrough { children }
            | MdInline::Link { children, .. } => s.push_str(&flatten_inlines(children)),
            MdInline::Code { code } => s.push_str(code),
            MdInline::Math { tex } => s.push_str(tex),
            MdInline::Image { alt, .. } => s.push_str(alt),
            MdInline::LineBreak => s.push(' '),
            MdInline::FootnoteReference { number } => s.push_str(&format!("[^{number}]")),
            MdInline::Html { html } => s.push_str(html),
        }
    }
    s
}

fn push_wrapped_spans(
    spans: Vec<Span<'static>>,
    indent: &str,
    max_width: usize,
    out: &mut Vec<Line<'static>>,
) {
    let mut current_line: Vec<Span<'static>> = Vec::new();
    let mut current_len = 0usize;

    for span in spans {
        for (part_idx, part) in span.content.split('\n').enumerate() {
            if part_idx > 0 {
                out.push(Line::from(std::mem::take(&mut current_line)));
                if !indent.is_empty() {
                    current_line.push(Span::raw(indent.to_string()));
                    current_len = indent.chars().count();
                } else {
                    current_len = 0;
                }
            }
            if part.is_empty() {
                continue;
            }
            for word in part.split_inclusive(' ') {
                let wlen = word.chars().count();
                if current_len > indent.chars().count() && current_len + wlen > max_width {
                    out.push(Line::from(std::mem::take(&mut current_line)));
                    if !indent.is_empty() {
                        current_line.push(Span::raw(indent.to_string()));
                        current_len = indent.chars().count();
                    } else {
                        current_len = 0;
                    }
                }
                current_line.push(Span::styled(word.to_string(), span.style));
                current_len += wlen;
            }
        }
    }
    if !current_line.is_empty() {
        out.push(Line::from(current_line));
    }
}

fn parse_hex_color(hex: &str) -> Option<Color> {
    let raw = hex.strip_prefix('#').unwrap_or(hex);
    if raw.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&raw[0..2], 16).ok()?;
    let g = u8::from_str_radix(&raw[2..4], 16).ok()?;
    let b = u8::from_str_radix(&raw[4..6], 16).ok()?;
    Some(Color::Rgb(r, g, b))
}
