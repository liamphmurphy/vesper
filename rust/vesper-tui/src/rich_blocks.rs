//! Terminal-native renderers for engineering rich blocks (`diff`, `run`, `changeset`, `logs`),
//! actionable cards (`choices`, `ask`, `workflow-run`), and Tier 3 graphical fallback stubs.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use vesper_client::rich_blocks::cards::{parse_rb_choices, parse_rb_workflow_run};
use vesper_client::rich_blocks::comparisons::{RbDiffLineKind, parse_rb_diff};
use vesper_client::rich_blocks::engineering::{
    RbChangeStatus, RbLogLevel, parse_rb_changeset, parse_rb_logs, parse_rb_run,
};
use vesper_client::rich_blocks::interactive::ask::parse_rb_ask;

use crate::theme;

const FALLBACK_KINDS: &[&str] = &[
    "chart",
    "map",
    "plot",
    "graph",
    "mermaid",
    "svg-image",
    "svg-steps",
    "annotate",
    "compare-images",
    "gallery",
    "product",
    "palette",
    "statblock",
    "handout",
    "week",
    "workout",
    "recipe",
    "itinerary",
    "quiz",
    "scene",
    "initiative",
    "stats",
    "compare",
    "timeline",
    "flame",
    "recommend",
];

/// Attempts to render a fenced code block as a Vesper rich block.
/// Returns `None` for ordinary code fences so the caller falls through to `syntect`.
pub fn try_render_rich_block(info: &str, code: &str, indent: &str) -> Option<Vec<Line<'static>>> {
    let kind = info
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();

    match kind.as_str() {
        "diff" => Some(render_diff(info, code, indent)),
        "run" => Some(render_run(code, indent)),
        "changeset" => Some(render_changeset(code, indent)),
        "logs" => Some(render_logs(code, indent)),
        "choices" => Some(render_choices_preview(code, indent)),
        "ask" => Some(render_ask_preview(code, indent)),
        "workflow-run" => Some(render_workflow_run_preview(code, indent)),
        k if FALLBACK_KINDS.contains(&k) => Some(render_fallback_stub(k, code, indent)),
        _ => None,
    }
}

fn render_diff(info: &str, code: &str, indent: &str) -> Vec<Line<'static>> {
    let Ok(spec) = parse_rb_diff(code.to_string(), Some(info.to_string())) else {
        return render_fallback_stub("diff", code, indent);
    };
    let title = spec
        .title
        .or(spec.filename)
        .unwrap_or_else(|| "diff".to_string());
    let mut out = vec![Line::from(vec![
        Span::styled(
            format!("{indent}┌─ diff: {title} "),
            Style::default()
                .bg(theme::BG_CODE_HEADER)
                .fg(theme::SKY)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("+{}", spec.additions),
            Style::default()
                .bg(theme::BG_CODE_HEADER)
                .fg(theme::SUCCESS)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ", Style::default().bg(theme::BG_CODE_HEADER)),
        Span::styled(
            format!("-{} ", spec.deletions),
            Style::default()
                .bg(theme::BG_CODE_HEADER)
                .fg(theme::DANGER)
                .add_modifier(Modifier::BOLD),
        ),
    ])];

    for line in &spec.lines {
        let (prefix, style) = match line.kind {
            RbDiffLineKind::Added => (
                "+",
                Style::default()
                    .bg(theme::BG_DIFF_ADD)
                    .fg(theme::SUCCESS_SOFT),
            ),
            RbDiffLineKind::Removed => (
                "-",
                Style::default()
                    .bg(theme::BG_DIFF_DEL)
                    .fg(theme::DANGER_SOFT),
            ),
            RbDiffLineKind::HunkHeader => ("@", Style::default().bg(theme::BG_CODE).fg(theme::SKY)),
            RbDiffLineKind::Context => (
                " ",
                Style::default().bg(theme::BG_CODE).fg(theme::INK_SECONDARY),
            ),
        };
        out.push(Line::from(vec![
            Span::styled(
                format!("{indent}│ "),
                Style::default().bg(theme::BG_CODE).fg(theme::BORDER_SUBTLE),
            ),
            Span::styled(format!("{prefix}{}", line.text), style),
        ]));
    }
    out.push(Line::from(Span::styled(
        format!("{indent}└─"),
        Style::default().fg(theme::BORDER_SUBTLE),
    )));
    out
}

fn render_run(code: &str, indent: &str) -> Vec<Line<'static>> {
    let Ok(run) = parse_rb_run(code.to_string()) else {
        return render_fallback_stub("run", code, indent);
    };
    let title = run.title.unwrap_or_else(|| "command run".to_string());
    let mut out = vec![Line::from(Span::styled(
        format!("{indent}┌─ run: {title} "),
        Style::default()
            .bg(theme::BG_CODE_HEADER)
            .fg(theme::SKY)
            .add_modifier(Modifier::BOLD),
    ))];

    for entry in &run.runs {
        let (badge, fg, bg) = match entry.exit_code {
            Some(0) => ("PASS", theme::SUCCESS, theme::SUCCESS_BG),
            Some(_) => ("FAIL", theme::DANGER_SOFT, theme::DANGER_BG),
            None => ("RUN", theme::AMBER, theme::AMBER_BG),
        };
        let label = entry
            .label
            .as_deref()
            .map(|l| format!("[{l}] "))
            .unwrap_or_default();
        out.push(Line::from(vec![
            Span::styled(
                format!("{indent}│ "),
                Style::default().fg(theme::BORDER_SUBTLE),
            ),
            Span::styled(
                format!("[{badge}]"),
                Style::default().bg(bg).fg(fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" {label}$ {}", entry.command),
                Style::default().fg(theme::INK_BODY),
            ),
        ]));
        if let Some(sum) = entry.summary {
            out.push(Line::from(vec![
                Span::styled(
                    format!("{indent}│   "),
                    Style::default().fg(theme::BORDER_SUBTLE),
                ),
                Span::styled(
                    format!("{} passed", sum.passed),
                    Style::default().fg(theme::SUCCESS),
                ),
                Span::styled(" · ", Style::default().fg(theme::INK_MUTED)),
                Span::styled(
                    format!("{} failed", sum.failed),
                    Style::default().fg(if sum.failed > 0 {
                        theme::DANGER
                    } else {
                        theme::INK_MUTED
                    }),
                ),
                Span::styled(" · ", Style::default().fg(theme::INK_MUTED)),
                Span::styled(
                    format!("{} skipped", sum.skipped),
                    Style::default().fg(theme::INK_MUTED),
                ),
            ]));
        }
        for fail in &entry.failures {
            out.push(Line::from(vec![
                Span::styled(
                    format!("{indent}│   ✗ "),
                    Style::default().fg(theme::DANGER),
                ),
                Span::styled(fail.name.clone(), Style::default().fg(theme::INK_BODY)),
            ]));
        }
    }
    out.push(Line::from(Span::styled(
        format!("{indent}└─"),
        Style::default().fg(theme::BORDER_SUBTLE),
    )));
    out
}

fn render_changeset(code: &str, indent: &str) -> Vec<Line<'static>> {
    let Ok(cs) = parse_rb_changeset(code.to_string()) else {
        return render_fallback_stub("changeset", code, indent);
    };
    let title = cs.title.unwrap_or_else(|| "changeset".to_string());
    let mut out = vec![Line::from(Span::styled(
        format!("{indent}┌─ changeset: {title} ({} files) ", cs.files.len()),
        Style::default()
            .bg(theme::BG_CODE_HEADER)
            .fg(theme::SKY)
            .add_modifier(Modifier::BOLD),
    ))];
    for f in &cs.files {
        let (letter, color) = match f.status {
            RbChangeStatus::Added => ("A", theme::SUCCESS),
            RbChangeStatus::Modified => ("M", theme::AMBER),
            RbChangeStatus::Deleted => ("D", theme::DANGER),
            RbChangeStatus::Renamed => ("R", theme::SKY),
        };
        let mut spans = vec![
            Span::styled(
                format!("{indent}│ "),
                Style::default().fg(theme::BORDER_SUBTLE),
            ),
            Span::styled(
                format!("{letter} "),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(f.path.clone(), Style::default().fg(theme::INK_BODY)),
        ];
        if let Some(a) = f.additions {
            spans.push(Span::styled(
                format!(" +{a}"),
                Style::default().fg(theme::SUCCESS),
            ));
        }
        if let Some(d) = f.deletions {
            spans.push(Span::styled(
                format!(" -{d}"),
                Style::default().fg(theme::DANGER),
            ));
        }
        if let Some(note) = &f.note {
            spans.push(Span::styled(
                format!(" — {note}"),
                Style::default().fg(theme::INK_MUTED),
            ));
        }
        out.push(Line::from(spans));
    }
    out.push(Line::from(Span::styled(
        format!("{indent}└─"),
        Style::default().fg(theme::BORDER_SUBTLE),
    )));
    out
}

fn render_logs(code: &str, indent: &str) -> Vec<Line<'static>> {
    let Ok(logs) = parse_rb_logs(code.to_string()) else {
        return render_fallback_stub("logs", code, indent);
    };
    let title = logs.title.unwrap_or_else(|| "logs".to_string());
    let mut out = vec![Line::from(Span::styled(
        format!("{indent}┌─ logs: {title} "),
        Style::default()
            .bg(theme::BG_CODE_HEADER)
            .fg(theme::SKY)
            .add_modifier(Modifier::BOLD),
    ))];
    for line in &logs.lines {
        let (lvl_text, color) = match line.level {
            Some(RbLogLevel::Fatal) => ("FATAL", theme::DANGER),
            Some(RbLogLevel::Error) => ("ERROR", theme::DANGER),
            Some(RbLogLevel::Warn) => ("WARN ", theme::AMBER),
            Some(RbLogLevel::Info) => ("INFO ", theme::SKY),
            Some(RbLogLevel::Debug) => ("DEBUG", theme::INK_MUTED),
            Some(RbLogLevel::Trace) => ("TRACE", theme::INK_MUTED),
            None => ("     ", theme::INK_SECONDARY),
        };
        let time = line
            .time
            .as_deref()
            .map(|t| format!("{t} "))
            .unwrap_or_default();
        out.push(Line::from(vec![
            Span::styled(
                format!("{indent}│ "),
                Style::default().fg(theme::BORDER_SUBTLE),
            ),
            Span::styled(time, Style::default().fg(theme::INK_MUTED)),
            Span::styled(
                format!("{lvl_text} "),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(line.message.clone(), Style::default().fg(theme::INK_BODY)),
        ]));
    }
    out.push(Line::from(Span::styled(
        format!("{indent}└─"),
        Style::default().fg(theme::BORDER_SUBTLE),
    )));
    out
}

fn render_choices_preview(code: &str, indent: &str) -> Vec<Line<'static>> {
    let Some(card) = parse_rb_choices(code.to_string()) else {
        return render_fallback_stub("choices", code, indent);
    };
    let mut out = vec![Line::from(Span::styled(
        format!(
            "{indent}┌─ choices: {} (Click card below or ^A)",
            card.question
        ),
        Style::default()
            .fg(theme::ACCENT_BRIGHT)
            .add_modifier(Modifier::BOLD),
    ))];
    for (idx, opt) in card.options.iter().enumerate() {
        let detail = if opt.detail.is_empty() {
            String::new()
        } else {
            format!(" — {}", opt.detail)
        };
        out.push(Line::from(vec![
            Span::styled(
                format!("{indent}│ {}. ", idx + 1),
                Style::default().fg(theme::SKY),
            ),
            Span::styled(opt.label.clone(), Style::default().fg(theme::INK_BODY)),
            Span::styled(detail, Style::default().fg(theme::INK_MUTED)),
        ]));
    }
    out.push(Line::from(Span::styled(
        format!("{indent}└─"),
        Style::default().fg(theme::BORDER_SUBTLE),
    )));
    out
}

fn render_ask_preview(code: &str, indent: &str) -> Vec<Line<'static>> {
    let Ok(ask) = parse_rb_ask(code.to_string()) else {
        return render_fallback_stub("ask", code, indent);
    };
    let title = ask.title.unwrap_or_else(|| "Questions".to_string());
    let mut out = vec![Line::from(Span::styled(
        format!(
            "{indent}┌─ ask: {title} ({} fields · Click card below or ^A)",
            ask.fields.len()
        ),
        Style::default()
            .fg(theme::ACCENT_BRIGHT)
            .add_modifier(Modifier::BOLD),
    ))];
    for f in &ask.fields {
        out.push(Line::from(vec![
            Span::styled(format!("{indent}│ • "), Style::default().fg(theme::SKY)),
            Span::styled(f.label.clone(), Style::default().fg(theme::INK_BODY)),
        ]));
    }
    out.push(Line::from(Span::styled(
        format!("{indent}└─"),
        Style::default().fg(theme::BORDER_SUBTLE),
    )));
    out
}

fn render_workflow_run_preview(code: &str, indent: &str) -> Vec<Line<'static>> {
    let Some(wf) = parse_rb_workflow_run(code.to_string()) else {
        return render_fallback_stub("workflow-run", code, indent);
    };
    vec![
        Line::from(Span::styled(
            format!(
                "{indent}┌─ workflow-run: {} (Click card below or ^A)",
                wf.workflow_id
            ),
            Style::default()
                .fg(theme::ACCENT_BRIGHT)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(vec![
            Span::styled(
                format!("{indent}│ "),
                Style::default().fg(theme::BORDER_SUBTLE),
            ),
            Span::styled(wf.input, Style::default().fg(theme::INK_BODY)),
        ]),
        Line::from(Span::styled(
            format!("{indent}└─"),
            Style::default().fg(theme::BORDER_SUBTLE),
        )),
    ]
}

fn render_fallback_stub(kind: &str, code: &str, indent: &str) -> Vec<Line<'static>> {
    let title = serde_json::from_str::<serde_json::Value>(code)
        .ok()
        .and_then(|v| v.get("title").and_then(|t| t.as_str()).map(str::to_string))
        .unwrap_or_else(|| "view in Vesper.app".to_string());
    vec![Line::from(Span::styled(
        format!("{indent}[ {kind}: {title} — view in Vesper.app ]"),
        Style::default().fg(theme::INK_MUTED),
    ))]
}
