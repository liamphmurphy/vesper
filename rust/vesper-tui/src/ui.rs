//! Responsive `ratatui` views for `vesper-tui` (80-col safe).

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, Paragraph, Wrap};
use vesper_client::store::turn_activity::TaStepState;

use crate::app::{App, ConnectionState, Focus};
use crate::markdown::render_markdown_lines;

/// Draws the entire `vesper-tui` frame (top bar, transcript + activity feed, composer, picker modal).
pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    let composer_height = (app.composer.lines().len() as u16 + 2).clamp(3, 7);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(4),
            Constraint::Length(composer_height),
            Constraint::Length(1),
        ])
        .split(area);

    draw_top_bar(frame, app, chunks[0]);
    draw_transcript(frame, app, chunks[1]);
    draw_composer(frame, app, chunks[2]);
    draw_status_bar(frame, app, chunks[3]);

    if app.focus == Focus::Picker {
        draw_picker_modal(frame, app, area);
    }
}

fn draw_top_bar(frame: &mut Frame, app: &App, area: Rect) {
    let chat_title = app
        .active_chat
        .as_ref()
        .map(|c| c.title.as_str())
        .unwrap_or("No chat selected");
    let persona = app
        .active_chat
        .as_ref()
        .and_then(|c| c.persona_name.as_deref())
        .unwrap_or("Assistant");
    let harness = app
        .active_chat
        .as_ref()
        .and_then(|c| c.harness.as_deref())
        .unwrap_or("default");
    let model = app
        .active_chat
        .as_ref()
        .and_then(|c| c.model.as_deref())
        .unwrap_or("");
    let repo = app
        .active_chat
        .as_ref()
        .and_then(|c| c.repository_url.as_deref())
        .map(short_repo_label)
        .unwrap_or("");

    let conn_color = match app.connection {
        ConnectionState::Connected => Color::Green,
        ConnectionState::Connecting | ConnectionState::Reconnecting => Color::Yellow,
        ConnectionState::Disconnected => Color::Red,
    };

    let mut spans = vec![
        Span::styled(
            " VESPER ",
            Style::default()
                .bg(Color::Cyan)
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(" {} / {} ", app.active_space_name(), chat_title)),
        Span::styled("│ ", Style::default().fg(Color::DarkGray)),
        Span::styled(persona.to_string(), Style::default().fg(Color::Magenta)),
        Span::styled(" · ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            if model.is_empty() {
                harness.to_string()
            } else {
                format!("{harness}:{model}")
            },
            Style::default().fg(Color::Yellow),
        ),
    ];

    if !repo.is_empty() {
        spans.push(Span::styled(" · ", Style::default().fg(Color::DarkGray)));
        spans.push(Span::styled(
            repo.to_string(),
            Style::default().fg(Color::Blue),
        ));
    }

    spans.push(Span::styled(" │ ", Style::default().fg(Color::DarkGray)));
    spans.push(Span::styled(
        format!("● {}", app.connection.label()),
        Style::default().fg(conn_color),
    ));

    if app.is_streaming() {
        spans.push(Span::styled(
            "  [RUNNING]",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
    }

    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_transcript(frame: &mut Frame, app: &mut App, area: Rect) {
    let border_style = if app.focus == Focus::Transcript {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(border_style)
        .title(" Transcript ");
    let inner = block.inner(area);
    let max_width = inner.width.saturating_sub(2).max(20) as usize;

    let mut lines: Vec<Line<'static>> = Vec::new();

    if app.messages.is_empty() && app.live_text.is_none() && app.run_events.is_empty() {
        lines.push(Line::from(Span::styled(
            "No messages yet. Type below to start a turn, or press Ctrl-K to switch chats.",
            Style::default().fg(Color::DarkGray),
        )));
    }

    for msg in &app.messages {
        let is_user = msg.role == "user";
        let header_label = if is_user {
            "You".to_string()
        } else {
            msg.persona_name
                .clone()
                .unwrap_or_else(|| "Assistant".to_string())
        };
        let header_style = if is_user {
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD)
        };
        lines.push(Line::from(Span::styled(
            format!("▸ {header_label}"),
            header_style,
        )));
        lines.extend(render_markdown_lines(&msg.body_md, max_width));
        lines.push(Line::default());
    }

    if let Some(activity) = app.folded_activity() {
        append_activity_lines(&activity, app.activity_expanded, &mut lines);
        lines.push(Line::default());
    }

    if let Some(live) = &app.live_text {
        let speaker = app
            .active_chat
            .as_ref()
            .and_then(|c| c.persona_name.as_deref())
            .unwrap_or("Assistant");
        lines.push(Line::from(vec![
            Span::styled(
                format!("▸ {speaker} "),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("(streaming…)", Style::default().fg(Color::DarkGray)),
        ]));
        lines.extend(render_markdown_lines(live, max_width));
    }

    let viewport_h = inner.height as usize;
    let total_lines = lines.len();
    let max_scroll = total_lines.saturating_sub(viewport_h);
    if app.follow_bottom || app.transcript_scroll > max_scroll {
        app.transcript_scroll = max_scroll;
    }

    let paragraph = Paragraph::new(lines)
        .block(block)
        .scroll((app.transcript_scroll as u16, 0));
    frame.render_widget(paragraph, area);
}

fn append_activity_lines(
    activity: &vesper_client::store::turn_activity::TaTurnActivity,
    expanded: bool,
    out: &mut Vec<Line<'static>>,
) {
    let toggle = if expanded { "▾" } else { "▸" };
    let target = activity
        .active_target
        .as_deref()
        .map(|t| format!(" · {t}"))
        .unwrap_or_default();
    out.push(Line::from(vec![
        Span::styled(
            format!("{toggle} Activity: {}", activity.status.phrase),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(target, Style::default().fg(Color::Cyan)),
        Span::styled(
            format!(
                "  ({} tool calls · Ctrl-T toggle)",
                activity.tool_call_count
            ),
            Style::default().fg(Color::DarkGray),
        ),
    ]));

    if !expanded {
        return;
    }

    if let Some(narration) = &activity.latest_narration {
        out.push(Line::from(Span::styled(
            format!("  │ {}", narration.text),
            Style::default().fg(Color::Gray),
        )));
    }

    for step in &activity.steps {
        let (icon, color) = match step.state {
            TaStepState::Done => ("✓", Color::Green),
            TaStepState::Active => ("●", Color::Cyan),
            TaStepState::Failed => ("✗", Color::Red),
            TaStepState::Planned => ("○", Color::DarkGray),
        };
        let detail = step
            .detail
            .as_deref()
            .map(|d| format!(" — {d}"))
            .unwrap_or_default();
        out.push(Line::from(vec![
            Span::styled(format!("  {icon} "), Style::default().fg(color)),
            Span::raw(step.title.clone()),
            Span::styled(detail, Style::default().fg(Color::DarkGray)),
        ]));
    }

    for sub in &activity.subagents {
        let label = sub.role.as_deref().unwrap_or(&sub.agent_type);
        out.push(Line::from(Span::styled(
            format!("  ↳ subagent {label} ({} calls)", sub.tool_call_count),
            Style::default().fg(Color::Blue),
        )));
    }
}

fn draw_composer(frame: &mut Frame, app: &App, area: Rect) {
    let focused = app.focus == Focus::Composer;
    let border_style = if focused {
        Style::default().fg(Color::Green)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let mode_label = app.composer.mode().label();
    let title = format!(" Composer [{mode_label}] (Ctrl-G $EDITOR, Enter send) ");
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(border_style)
        .title(title);
    let inner = block.inner(area);

    let lines: Vec<Line<'static>> = if app.composer.is_empty() && !focused {
        vec![Line::from(Span::styled(
            "Press i to compose…",
            Style::default().fg(Color::DarkGray),
        ))]
    } else {
        app.composer
            .lines()
            .iter()
            .map(|l| Line::from(l.clone()))
            .collect()
    };

    let paragraph = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false });
    frame.render_widget(paragraph, area);

    if focused && inner.width > 0 && inner.height > 0 {
        let (row, col) = app.composer.cursor();
        let cx = inner.x + (col as u16).min(inner.width.saturating_sub(1));
        let cy = inner.y + (row as u16).min(inner.height.saturating_sub(1));
        frame.set_cursor_position((cx, cy));
    }
}

fn draw_status_bar(frame: &mut Frame, app: &App, area: Rect) {
    let text = if let Some(notice) = &app.status_notice {
        notice.clone()
    } else {
        "Ctrl-K chats · Ctrl-P persona · Ctrl-H harness · Ctrl-O repo · Ctrl-T activity · Ctrl-G $EDITOR · Ctrl-C cancel/quit"
            .to_string()
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            text,
            Style::default().fg(Color::DarkGray),
        ))),
        area,
    );
}

fn draw_picker_modal(frame: &mut Frame, app: &App, area: Rect) {
    let Some(picker) = &app.picker else {
        return;
    };
    let popup = centered_rect(76, 65, area);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .title(format!(" {} ", picker.kind.title()));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(1)])
        .split(inner);

    let query_line = Line::from(vec![
        Span::styled("> ", Style::default().fg(Color::Cyan)),
        Span::raw(picker.query.clone()),
    ]);
    frame.render_widget(Paragraph::new(query_line), chunks[0]);

    let items: Vec<ListItem> = picker
        .visible_items()
        .into_iter()
        .enumerate()
        .map(|(idx, item)| {
            let selected = idx == picker.selected;
            let style = if selected {
                Style::default()
                    .bg(Color::Cyan)
                    .fg(Color::Black)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let sub_style = if selected {
                Style::default().bg(Color::Cyan).fg(Color::Black)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            ListItem::new(Line::from(vec![
                Span::styled(format!(" {} ", item.title), style),
                Span::styled(format!(" {}", item.subtitle), sub_style),
            ]))
        })
        .collect();

    frame.render_widget(List::new(items), chunks[1]);
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1])[1]
}

fn short_repo_label(url: &str) -> &str {
    url.trim_end_matches(".git")
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(url)
}
