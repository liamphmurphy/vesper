//! Terminal-native renderers for engineering rich blocks (`diff`, `run`, `changeset`, `logs`),
//! actionable cards (`choices`, `ask`, `workflow-run`), and Tier 3 graphical fallback stubs.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use vesper_client::rich_blocks::cards::{parse_rb_choices, parse_rb_workflow_run};
use vesper_client::rich_blocks::comparisons::{RbDiffLineKind, parse_rb_diff};
use vesper_client::rich_blocks::engineering::{
    RbChangeStatus, RbLogLevel, parse_rb_changeset, parse_rb_logs, parse_rb_run,
};
use vesper_client::rich_blocks::interactive::ask::parse_rb_ask;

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
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("+{}", spec.additions),
            Style::default().fg(Color::Green),
        ),
        Span::raw(" "),
        Span::styled(
            format!("-{}", spec.deletions),
            Style::default().fg(Color::Red),
        ),
    ])];

    for line in &spec.lines {
        let (prefix, style) = match line.kind {
            RbDiffLineKind::Added => ("+", Style::default().fg(Color::Green)),
            RbDiffLineKind::Removed => ("-", Style::default().fg(Color::Red)),
            RbDiffLineKind::HunkHeader => ("@", Style::default().fg(Color::Cyan)),
            RbDiffLineKind::Context => (" ", Style::default().fg(Color::Gray)),
        };
        out.push(Line::from(vec![
            Span::styled(format!("{indent}│ "), Style::default().fg(Color::DarkGray)),
            Span::styled(format!("{prefix}{}", line.text), style),
        ]));
    }
    out.push(Line::from(Span::styled(
        format!("{indent}└─"),
        Style::default().fg(Color::DarkGray),
    )));
    out
}

fn render_run(code: &str, indent: &str) -> Vec<Line<'static>> {
    let Ok(run) = parse_rb_run(code.to_string()) else {
        return render_fallback_stub("run", code, indent);
    };
    let title = run.title.unwrap_or_else(|| "command run".to_string());
    let mut out = vec![Line::from(Span::styled(
        format!("{indent}┌─ run: {title}"),
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    ))];

    for entry in &run.runs {
        let (badge, color) = match entry.exit_code {
            Some(0) => ("PASS", Color::Green),
            Some(_) => ("FAIL", Color::Red),
            None => ("RUN", Color::Yellow),
        };
        let label = entry
            .label
            .as_deref()
            .map(|l| format!("[{l}] "))
            .unwrap_or_default();
        out.push(Line::from(vec![
            Span::styled(format!("{indent}│ "), Style::default().fg(Color::DarkGray)),
            Span::styled(
                format!("[{badge}] "),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("{label}$ {}", entry.command), Style::default()),
        ]));
        if let Some(sum) = entry.summary {
            out.push(Line::from(vec![
                Span::styled(
                    format!("{indent}│   "),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(
                    format!("{} passed", sum.passed),
                    Style::default().fg(Color::Green),
                ),
                Span::raw(" · "),
                Span::styled(
                    format!("{} failed", sum.failed),
                    Style::default().fg(if sum.failed > 0 {
                        Color::Red
                    } else {
                        Color::DarkGray
                    }),
                ),
                Span::raw(" · "),
                Span::styled(
                    format!("{} skipped", sum.skipped),
                    Style::default().fg(Color::DarkGray),
                ),
            ]));
        }
        for fail in &entry.failures {
            out.push(Line::from(vec![
                Span::styled(format!("{indent}│   ✗ "), Style::default().fg(Color::Red)),
                Span::raw(fail.name.clone()),
            ]));
        }
    }
    out.push(Line::from(Span::styled(
        format!("{indent}└─"),
        Style::default().fg(Color::DarkGray),
    )));
    out
}

fn render_changeset(code: &str, indent: &str) -> Vec<Line<'static>> {
    let Ok(cs) = parse_rb_changeset(code.to_string()) else {
        return render_fallback_stub("changeset", code, indent);
    };
    let title = cs.title.unwrap_or_else(|| "changeset".to_string());
    let mut out = vec![Line::from(Span::styled(
        format!("{indent}┌─ changeset: {title} ({} files)", cs.files.len()),
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    ))];
    for f in &cs.files {
        let (letter, color) = match f.status {
            RbChangeStatus::Added => ("A", Color::Green),
            RbChangeStatus::Modified => ("M", Color::Yellow),
            RbChangeStatus::Deleted => ("D", Color::Red),
            RbChangeStatus::Renamed => ("R", Color::Blue),
        };
        let mut spans = vec![
            Span::styled(format!("{indent}│ "), Style::default().fg(Color::DarkGray)),
            Span::styled(
                format!("{letter} "),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::raw(f.path.clone()),
        ];
        if let Some(a) = f.additions {
            spans.push(Span::styled(
                format!(" +{a}"),
                Style::default().fg(Color::Green),
            ));
        }
        if let Some(d) = f.deletions {
            spans.push(Span::styled(
                format!(" -{d}"),
                Style::default().fg(Color::Red),
            ));
        }
        if let Some(note) = &f.note {
            spans.push(Span::styled(
                format!(" — {note}"),
                Style::default().fg(Color::DarkGray),
            ));
        }
        out.push(Line::from(spans));
    }
    out.push(Line::from(Span::styled(
        format!("{indent}└─"),
        Style::default().fg(Color::DarkGray),
    )));
    out
}

fn render_logs(code: &str, indent: &str) -> Vec<Line<'static>> {
    let Ok(logs) = parse_rb_logs(code.to_string()) else {
        return render_fallback_stub("logs", code, indent);
    };
    let title = logs.title.unwrap_or_else(|| "logs".to_string());
    let mut out = vec![Line::from(Span::styled(
        format!("{indent}┌─ logs: {title}"),
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    ))];
    for line in &logs.lines {
        let (lvl_text, color) = match line.level {
            Some(RbLogLevel::Fatal) => ("FATAL", Color::Red),
            Some(RbLogLevel::Error) => ("ERROR", Color::Red),
            Some(RbLogLevel::Warn) => ("WARN ", Color::Yellow),
            Some(RbLogLevel::Info) => ("INFO ", Color::Cyan),
            Some(RbLogLevel::Debug) => ("DEBUG", Color::DarkGray),
            Some(RbLogLevel::Trace) => ("TRACE", Color::DarkGray),
            None => ("     ", Color::Gray),
        };
        let time = line
            .time
            .as_deref()
            .map(|t| format!("{t} "))
            .unwrap_or_default();
        out.push(Line::from(vec![
            Span::styled(format!("{indent}│ "), Style::default().fg(Color::DarkGray)),
            Span::styled(time, Style::default().fg(Color::DarkGray)),
            Span::styled(
                format!("{lvl_text} "),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::raw(line.message.clone()),
        ]));
    }
    out.push(Line::from(Span::styled(
        format!("{indent}└─"),
        Style::default().fg(Color::DarkGray),
    )));
    out
}

fn render_choices_preview(code: &str, indent: &str) -> Vec<Line<'static>> {
    let Some(card) = parse_rb_choices(code.to_string()) else {
        return render_fallback_stub("choices", code, indent);
    };
    let mut out = vec![Line::from(Span::styled(
        format!("{indent}┌─ choices: {} (Ctrl-A to pick)", card.question),
        Style::default()
            .fg(Color::Magenta)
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
                Style::default().fg(Color::Cyan),
            ),
            Span::raw(opt.label.clone()),
            Span::styled(detail, Style::default().fg(Color::DarkGray)),
        ]));
    }
    out.push(Line::from(Span::styled(
        format!("{indent}└─"),
        Style::default().fg(Color::DarkGray),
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
            "{indent}┌─ ask: {title} ({} fields · Ctrl-A to answer)",
            ask.fields.len()
        ),
        Style::default()
            .fg(Color::Magenta)
            .add_modifier(Modifier::BOLD),
    ))];
    for f in &ask.fields {
        out.push(Line::from(vec![
            Span::styled(format!("{indent}│ • "), Style::default().fg(Color::Cyan)),
            Span::raw(f.label.clone()),
        ]));
    }
    out.push(Line::from(Span::styled(
        format!("{indent}└─"),
        Style::default().fg(Color::DarkGray),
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
                "{indent}┌─ workflow-run: {} (Ctrl-A to confirm)",
                wf.workflow_id
            ),
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(vec![
            Span::styled(format!("{indent}│ "), Style::default().fg(Color::DarkGray)),
            Span::raw(wf.input),
        ]),
        Line::from(Span::styled(
            format!("{indent}└─"),
            Style::default().fg(Color::DarkGray),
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
        Style::default().fg(Color::DarkGray),
    ))]
}
