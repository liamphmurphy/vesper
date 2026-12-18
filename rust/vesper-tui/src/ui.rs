//! Atelier borderless editorial `ratatui` UI for `vesper-tui` (mouse-first, 80-col safe).

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use vesper_client_store::turn_activity::TaStepState;

use crate::app::{App, ConnectionState, DrawerTab, Focus};
use crate::approvals::ApprovalModal;
use crate::markdown::render_markdown_lines;
use crate::mouse::{ClickTarget, ScrollZone, contains};
use crate::picker::PickerKind;
use crate::theme;

const SIDEBAR_MIN_WIDTH: u16 = 92;
const SIDEBAR_WIDTH: u16 = 28;

/// Draws the entire Atelier frame and refreshes `app.hit_map` for deterministic mouse handling.
pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    app.hit_map.clear();

    // Base canvas fill so every cell shares Atelier's warm obsidian tone.
    fill_bg(frame, area, theme::BG_CANVAS);

    if area.width < 20 || area.height < 8 {
        let msg = Paragraph::new("Terminal too small for Vesper TUI")
            .style(Style::default().fg(theme::INK_MUTED).bg(theme::BG_CANVAS));
        frame.render_widget(msg, area);
        return;
    }

    // Top-level vertical split: main workspace + 1-row clickable bottom keycap bar.
    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(6), Constraint::Length(1)])
        .split(area);

    let show_sidebar = app.sidebar_open && root[0].width >= SIDEBAR_MIN_WIDTH;
    let main_area = if show_sidebar {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(SIDEBAR_WIDTH),
                Constraint::Length(1),
                Constraint::Min(40),
            ])
            .split(root[0]);
        draw_sidebar(frame, app, cols[0]);
        draw_v_divider(frame, cols[1], theme::BG_CANVAS);
        cols[2]
    } else {
        root[0]
    };

    draw_main_column(frame, app, main_area, show_sidebar);
    draw_keybar(frame, app, root[1]);

    // Centered overlays (drawn last so hit_map prioritizes them).
    match app.focus {
        Focus::Picker => draw_picker_modal(frame, app, area),
        Focus::Approval => draw_approval_modal(frame, app, area),
        Focus::Shortcuts => draw_shortcuts_modal(frame, app, area),
        Focus::Composer | Focus::Transcript => {}
    }
}

fn draw_sidebar(frame: &mut Frame, app: &mut App, area: Rect) {
    fill_bg(frame, area, theme::BG_SIDEBAR);
    if area.height < 6 || area.width < 16 {
        return;
    }

    let hover = app.hover_pos;
    let has_approval = app.pending_approval_count() > 0;
    let approval_card_h: u16 = if has_approval && area.height >= 18 {
        4
    } else {
        0
    };

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),               // Brand + [+ New]
            Constraint::Length(1),               // Spacer
            Constraint::Length(1),               // Space filter pills
            Constraint::Length(1),               // CHATS header + collapse
            Constraint::Min(2),                  // Scrollable chat list
            Constraint::Length(approval_card_h), // Optional pending approval card
            Constraint::Length(1),               // Spacer
            Constraint::Length(1),               // Footer buttons
        ])
        .split(area);

    // Row 0: Brand + [+ New]
    let brand_rect = inset_x(rows[0], 1);
    let new_label = " + New ";
    let new_w = cell_len(new_label);
    let brand_text = "◆ VESPER";
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            brand_text,
            Style::default()
                .bg(theme::BG_SIDEBAR)
                .fg(theme::ACCENT_BRIGHT)
                .add_modifier(Modifier::BOLD),
        ))),
        Rect::new(
            brand_rect.x,
            brand_rect.y,
            brand_rect.width.saturating_sub(new_w + 1),
            1,
        ),
    );
    if brand_rect.width > new_w + 8 {
        let new_rect = Rect::new(
            brand_rect.x + brand_rect.width.saturating_sub(new_w),
            brand_rect.y,
            new_w,
            1,
        );
        let hov = is_hovered(hover, new_rect);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                new_label,
                theme::pill_style(theme::BG_PILL_ACCENT, theme::ACCENT_SOFT, hov)
                    .add_modifier(Modifier::BOLD),
            ))),
            new_rect,
        );
        app.hit_map.push(new_rect, ClickTarget::NewChat);
    }

    // Row 2: Clickable Space Filter Pills
    let pills_area = inset_x(rows[2], 1);
    let mut cx = pills_area.x;
    let max_x = pills_area.x + pills_area.width;

    let mut space_pills: Vec<(Option<String>, String)> = vec![(None, "All".to_string())];
    for sp in &app.spaces {
        space_pills.push((Some(sp.id.clone()), truncate_chars(&sp.name, 9)));
    }
    for (sp_id, name) in space_pills {
        let label = format!(" {name} ");
        let w = cell_len(&label);
        if cx + w > max_x {
            break;
        }
        let rect = Rect::new(cx, pills_area.y, w, 1);
        let active = app.space_filter_id == sp_id;
        let hov = is_hovered(hover, rect);
        let style = if active {
            Style::default()
                .bg(theme::BG_PILL_ACCENT)
                .fg(theme::ACCENT_SOFT)
                .add_modifier(Modifier::BOLD)
        } else {
            theme::pill_style(theme::BG_PILL, theme::INK_SECONDARY, hov)
        };
        frame.render_widget(Paragraph::new(Line::from(Span::styled(label, style))), rect);
        app.hit_map.push(rect, ClickTarget::SpaceFilter(sp_id));
        cx = cx.saturating_add(w + 1);
    }

    // Row 3: Section header + collapse button
    let hdr_area = inset_x(rows[3], 1);
    let collapse_lbl = " ◀ ";
    let collapse_w = cell_len(collapse_lbl);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "CHATS · Alt+1-9",
            Style::default()
                .bg(theme::BG_SIDEBAR)
                .fg(theme::INK_MUTED)
                .add_modifier(Modifier::BOLD),
        ))),
        Rect::new(
            hdr_area.x,
            hdr_area.y,
            hdr_area.width.saturating_sub(collapse_w),
            1,
        ),
    );
    let collapse_rect = Rect::new(
        hdr_area.x + hdr_area.width.saturating_sub(collapse_w),
        hdr_area.y,
        collapse_w,
        1,
    );
    let hov_col = is_hovered(hover, collapse_rect);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            collapse_lbl,
            Style::default()
                .bg(if hov_col {
                    theme::BG_PILL
                } else {
                    theme::BG_SIDEBAR
                })
                .fg(if hov_col {
                    theme::INK_PRIMARY
                } else {
                    theme::INK_MUTED
                }),
        ))),
        collapse_rect,
    );
    app.hit_map.push(collapse_rect, ClickTarget::ToggleSidebar);

    // Row 4: Scrollable chat list
    let list_area = rows[4];
    app.hit_map.push_scroll_zone(list_area, ScrollZone::Sidebar);
    let chats: Vec<_> = app.visible_sidebar_chats().into_iter().cloned().collect();
    if chats.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                " No chats yet",
                Style::default().bg(theme::BG_SIDEBAR).fg(theme::INK_MUTED),
            ))),
            Rect::new(
                list_area.x + 1,
                list_area.y,
                list_area.width.saturating_sub(2),
                1,
            ),
        );
    } else {
        let row_h: u16 = if list_area.height >= 8 { 2 } else { 1 };
        let max_visible = (list_area.height / row_h).max(1) as usize;
        let max_scroll = chats.len().saturating_sub(max_visible);
        if app.sidebar_scroll > max_scroll {
            app.sidebar_scroll = max_scroll;
        }
        let active_id = app.active_chat.as_ref().map(|c| c.id.as_str());
        let active_has_approval = app.pending_approval_count() > 0;

        for (slot, (orig_idx, chat)) in chats
            .iter()
            .enumerate()
            .skip(app.sidebar_scroll)
            .take(max_visible)
            .enumerate()
        {
            let y = list_area.y + (slot as u16) * row_h;
            let row_rect = Rect::new(list_area.x, y, list_area.width, row_h);
            let is_active = active_id == Some(chat.id.as_str());
            let is_hov = is_hovered(hover, row_rect);
            let bg = if is_active {
                theme::BG_ROW_ACTIVE
            } else if is_hov {
                theme::BG_ROW_HOVER
            } else {
                theme::BG_SIDEBAR
            };
            fill_bg(frame, row_rect, bg);

            let bar_fg = if is_active { theme::ACCENT } else { bg };
            let is_running = chat.active_run_id.is_some() || (is_active && app.is_streaming());
            let (dot, dot_fg) = if is_running {
                ("●", theme::SUCCESS)
            } else if is_active {
                ("●", theme::ACCENT_BRIGHT)
            } else {
                ("○", theme::INK_MUTED)
            };

            let show_alert = is_active && active_has_approval;
            let title_budget = list_area
                .width
                .saturating_sub(if show_alert { 7 } else { 5 })
                as usize;
            let title = truncate_chars(&chat.title, title_budget);
            let mut line1 = vec![
                Span::styled("▎", Style::default().bg(bg).fg(bar_fg)),
                Span::styled(format!(" {dot} "), Style::default().bg(bg).fg(dot_fg)),
                Span::styled(
                    title,
                    Style::default()
                        .bg(bg)
                        .fg(if is_active {
                            theme::INK_PRIMARY
                        } else {
                            theme::INK_BODY
                        })
                        .add_modifier(if is_active {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
            ];
            if show_alert {
                line1.push(Span::styled(
                    " !",
                    Style::default()
                        .bg(bg)
                        .fg(theme::AMBER)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            frame.render_widget(
                Paragraph::new(Line::from(line1)),
                Rect::new(row_rect.x, row_rect.y, row_rect.width, 1),
            );

            if row_h == 2 {
                let idx_tag = if orig_idx < 9 {
                    format!("{} · ", orig_idx + 1)
                } else {
                    String::new()
                };
                let persona = chat.persona_name.as_deref().unwrap_or("Assistant");
                let harness = chat.harness.as_deref().unwrap_or("default");
                let sub = truncate_chars(
                    &format!("{idx_tag}{persona} · {harness}"),
                    list_area.width.saturating_sub(5) as usize,
                );
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled("▎", Style::default().bg(bg).fg(bar_fg)),
                        Span::styled(
                            format!("   {sub}"),
                            Style::default().bg(bg).fg(theme::INK_MUTED),
                        ),
                    ])),
                    Rect::new(row_rect.x, row_rect.y + 1, row_rect.width, 1),
                );
            }

            app.hit_map
                .push(row_rect, ClickTarget::SelectChat(chat.id.clone()));
        }
    }

    // Row 5: Pending Approval Queue Card (when active)
    if approval_card_h > 0 {
        let card_rect = inset_x(rows[5], 1);
        let hov = is_hovered(hover, card_rect);
        let card_bg = if hov {
            theme::AMBER_BG
        } else {
            theme::BG_APPROVAL_SIDEBAR
        };
        fill_bg(frame, card_rect, card_bg);

        let (headline, detail) = if let Some(push) = app.active_pending_push() {
            (
                "✦ Push Request".to_string(),
                truncate_chars(&push.branch, card_rect.width.saturating_sub(2) as usize),
            )
        } else {
            (
                "✦ Prompt Waiting".to_string(),
                "Actionable card ready".to_string(),
            )
        };
        let count = app.pending_approval_count();
        let card_lines = vec![
            Line::from(Span::styled(
                format!(" NEEDS APPROVAL ({count})"),
                Style::default()
                    .bg(card_bg)
                    .fg(theme::AMBER_DARK)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                format!(" {headline}"),
                Style::default()
                    .bg(card_bg)
                    .fg(theme::AMBER)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                format!(" {detail}"),
                Style::default().bg(card_bg).fg(theme::INK_PRIMARY),
            )),
            Line::from(Span::styled(
                " Click to review · ^A",
                Style::default().bg(card_bg).fg(theme::INK_SECONDARY),
            )),
        ];
        frame.render_widget(Paragraph::new(card_lines), card_rect);
        app.hit_map
            .push(card_rect, ClickTarget::SidebarApprovalCard);
    }

    // Row 7: Footer buttons ([⌘ Palette ^K] [? Keys])
    let foot = inset_x(rows[7], 1);
    let pal_lbl = " ⌘ Palette ^K ";
    let key_lbl = " ? Keys ";
    let pal_w = cell_len(pal_lbl).min(foot.width);
    let pal_rect = Rect::new(foot.x, foot.y, pal_w, 1);
    let hov_p = is_hovered(hover, pal_rect);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            pal_lbl,
            theme::pill_style(theme::BG_PILL, theme::INK_BODY, hov_p),
        ))),
        pal_rect,
    );
    app.hit_map.push(pal_rect, ClickTarget::OpenPalette);

    let key_w = cell_len(key_lbl);
    if foot.width > pal_w + key_w {
        let key_rect = Rect::new(foot.x + foot.width - key_w, foot.y, key_w, 1);
        let hov_k = is_hovered(hover, key_rect);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                key_lbl,
                theme::pill_style(theme::BG_PILL, theme::INK_BODY, hov_k),
            ))),
            key_rect,
        );
        app.hit_map.push(key_rect, ClickTarget::OpenShortcuts);
    }
}

fn draw_main_column(frame: &mut Frame, app: &mut App, area: Rect, sidebar_visible: bool) {
    let composer_lines = app.composer.lines().len().clamp(1, 5) as u16;
    // Rounded border (2) + input lines + footer toolbar (1)
    let composer_height = composer_lines + 3 + u16::from(app.active_run_id.is_some());

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2), // Slim editorial context header + hairline
            Constraint::Min(4),    // Transcript (+ optional right drawer)
            Constraint::Length(composer_height),
        ])
        .split(area);

    draw_context_header(frame, app, chunks[0], sidebar_visible);

    if app.drawer_open && chunks[1].width >= 60 {
        let body = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Percentage(68),
                Constraint::Length(1),
                Constraint::Min(22),
            ])
            .split(chunks[1]);
        draw_transcript(frame, app, body[0]);
        draw_v_divider(frame, body[1], theme::BG_CANVAS);
        draw_drawer(frame, app, body[2]);
    } else {
        draw_transcript(frame, app, chunks[1]);
    }

    draw_composer(frame, app, chunks[2]);
}

fn draw_context_header(frame: &mut Frame, app: &mut App, area: Rect, sidebar_visible: bool) {
    fill_bg(frame, area, theme::BG_CANVAS);
    if area.height == 0 {
        return;
    }

    let hover = app.hover_pos;
    let bar = Rect::new(area.x + 1, area.y, area.width.saturating_sub(2), 1);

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

    // Build right-aligned clickable context pills first so we know remaining space for title.
    let mut right_items: Vec<(String, Color, Color, Option<ClickTarget>)> = Vec::new();

    right_items.push((
        format!(" ● {} ▾ ", truncate_chars(persona, 12)),
        theme::BG_PILL_ACCENT,
        theme::ACCENT_SOFT,
        Some(ClickTarget::OpenPersonaPicker),
    ));

    let harness_lbl = if model.is_empty() {
        truncate_chars(harness, 12)
    } else {
        truncate_chars(&format!("{harness}:{model}"), 16)
    };
    right_items.push((
        format!(" ✦ {harness_lbl} ▾ "),
        theme::SKY_BG,
        theme::SKY,
        Some(ClickTarget::OpenHarnessPicker),
    ));

    if !repo.is_empty() && bar.width >= 76 {
        right_items.push((
            format!(" ⎇ {} ▾ ", truncate_chars(repo, 12)),
            theme::REPO_BG,
            theme::REPO_GREEN,
            Some(ClickTarget::OpenRepoPicker),
        ));
    }

    if bar.width >= 64 {
        let drawer_bg = if app.drawer_open {
            theme::BG_PILL_ACCENT
        } else {
            theme::BG_PILL
        };
        let drawer_fg = if app.drawer_open {
            theme::ACCENT_SOFT
        } else {
            theme::INK_BODY
        };
        right_items.push((
            " ☰ Plan ^B ".to_string(),
            drawer_bg,
            drawer_fg,
            Some(ClickTarget::ToggleDrawer),
        ));
    }

    let conn_fg = match app.connection {
        ConnectionState::Connected => theme::SUCCESS,
        ConnectionState::Connecting | ConnectionState::Reconnecting => theme::AMBER,
        ConnectionState::Disconnected => theme::DANGER,
    };
    let status_lbl = if app.is_streaming() {
        " ● RUN ".to_string()
    } else {
        format!(" ● {} ", app.connection.label())
    };
    right_items.push((status_lbl, theme::BG_CANVAS, conn_fg, None));

    // Left controls: when sidebar is collapsed, show brand + clickable [▶ Chats] button.
    let mut lx = bar.x;
    if !sidebar_visible {
        let brand = "◆ VESPER ";
        let bw = cell_len(brand).min(bar.width);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                brand,
                Style::default()
                    .bg(theme::BG_CANVAS)
                    .fg(theme::ACCENT_BRIGHT)
                    .add_modifier(Modifier::BOLD),
            ))),
            Rect::new(lx, bar.y, bw, 1),
        );
        lx = lx.saturating_add(bw);

        let toggle_lbl = " ▶ Chats ";
        let tw = cell_len(toggle_lbl);
        if lx + tw < bar.x + bar.width {
            let trect = Rect::new(lx, bar.y, tw, 1);
            let hov = is_hovered(hover, trect);
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    toggle_lbl,
                    theme::pill_style(theme::BG_PILL, theme::INK_BODY, hov),
                ))),
                trect,
            );
            app.hit_map.push(trect, ClickTarget::ToggleSidebar);
            lx = lx.saturating_add(tw + 1);
        }
    }

    // Place right items from right edge backwards while keeping at least 14 cols for title.
    let min_title_end = (lx + 14).min(bar.x + bar.width);
    let mut rx = bar.x + bar.width;
    for (label, bg, fg, target) in right_items.into_iter().rev() {
        let w = cell_len(&label);
        if rx < min_title_end + w {
            continue;
        }
        rx -= w;
        let rect = Rect::new(rx, bar.y, w, 1);
        let hov = target.is_some() && is_hovered(hover, rect);
        let style = if target.is_some() {
            theme::pill_style(bg, fg, hov)
        } else {
            Style::default()
                .bg(bg)
                .fg(fg)
                .add_modifier(if app.is_streaming() {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                })
        };
        frame.render_widget(Paragraph::new(Line::from(Span::styled(label, style))), rect);
        if let Some(t) = target {
            app.hit_map.push(rect, t);
        }
        if rx > min_title_end {
            rx = rx.saturating_sub(1);
        }
    }

    // Render chat title + optional Space badge in remaining left space.
    let title_budget = rx.saturating_sub(lx) as usize;
    if title_budget > 2 {
        let space_name = app.active_space_name();
        let show_space = title_budget > chat_title.chars().count() + space_name.chars().count() + 4;
        let title_str = truncate_chars(
            chat_title,
            if show_space {
                title_budget.saturating_sub(space_name.chars().count() + 4)
            } else {
                title_budget
            },
        );
        let mut spans = vec![Span::styled(
            title_str,
            Style::default()
                .bg(theme::BG_CANVAS)
                .fg(theme::INK_PRIMARY)
                .add_modifier(Modifier::BOLD),
        )];
        if show_space {
            spans.push(Span::styled(" ", Style::default().bg(theme::BG_CANVAS)));
            spans.push(Span::styled(
                format!(" {space_name} "),
                Style::default().bg(theme::BG_PILL).fg(theme::INK_SECONDARY),
            ));
        }
        frame.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect::new(lx, bar.y, rx.saturating_sub(lx), 1),
        );
    }

    // Hairline divider beneath header
    if area.height >= 2 {
        draw_h_divider(frame, Rect::new(area.x, area.y + 1, area.width, 1));
    }
}

/// Interactive hit item attached to a logical line inside the scrolled transcript.
struct LineHit {
    line_idx: usize,
    x_offset: u16,
    width: u16,
    target: ClickTarget,
}

fn draw_transcript(frame: &mut Frame, app: &mut App, area: Rect) {
    fill_bg(frame, area, theme::BG_CANVAS);
    if area.width < 8 || area.height < 2 {
        return;
    }

    app.hit_map.push(area, ClickTarget::FocusTranscript);
    app.hit_map.push_scroll_zone(area, ScrollZone::Transcript);

    let pad_x: u16 = if area.width >= 76 { 2 } else { 1 };
    let content_rect = Rect::new(
        area.x + pad_x,
        area.y,
        area.width.saturating_sub(pad_x * 2 + 1), // reserve 1 col for scrollbar
        area.height,
    );
    let max_width = content_rect.width.saturating_sub(3).max(20) as usize;
    let last_assistant_idx = app
        .messages
        .iter()
        .enumerate()
        .rev()
        .find(|(_, m)| m.role != "user")
        .map(|(i, _)| i);

    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut line_hits: Vec<LineHit> = Vec::new();

    if app.messages.is_empty() && app.live_text.is_none() && app.run_events.is_empty() {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            "  Welcome to Vesper Atelier.",
            Style::default()
                .fg(theme::ACCENT_BRIGHT)
                .add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(Span::styled(
            "  Type below to start a turn, press / for commands, or click any pill or chat.",
            Style::default().fg(theme::INK_MUTED),
        )));
    }

    for (msg_idx, msg) in app.messages.iter().enumerate() {
        let is_user = msg.role == "user";
        let bar_color = if is_user {
            theme::USER_GREEN
        } else {
            theme::ACCENT
        };
        let header_label = if is_user {
            "You".to_string()
        } else {
            msg.persona_name
                .clone()
                .unwrap_or_else(|| "Assistant".to_string())
        };
        let header_color = if is_user {
            theme::USER_GREEN
        } else {
            theme::ACCENT_BRIGHT
        };

        let header_line_idx = lines.len();
        let copy_lbl = " ⎘ Copy ";
        let retry_lbl = " ↻ Retry ";
        let show_retry = last_assistant_idx == Some(msg_idx) && app.last_user_message.is_some();

        let left_prefix = format!("▎ {header_label}");
        let mut spans = vec![
            Span::styled("▎ ", Style::default().fg(bar_color)),
            Span::styled(
                header_label.clone(),
                Style::default()
                    .fg(header_color)
                    .add_modifier(Modifier::BOLD),
            ),
        ];

        let left_len = cell_len(&left_prefix);
        let right_len = cell_len(copy_lbl)
            + if show_retry {
                cell_len(retry_lbl) + 1
            } else {
                0
            };

        if content_rect.width > left_len + right_len + 3 {
            let gap = content_rect.width - left_len - right_len;
            spans.push(Span::raw(" ".repeat(gap as usize)));
            let copy_x = left_len + gap;
            spans.push(Span::styled(
                copy_lbl,
                Style::default().bg(theme::BG_PILL).fg(theme::INK_SECONDARY),
            ));
            line_hits.push(LineHit {
                line_idx: header_line_idx,
                x_offset: copy_x,
                width: cell_len(copy_lbl),
                target: ClickTarget::CopyMessage(msg_idx),
            });
            if show_retry {
                spans.push(Span::raw(" "));
                let retry_x = copy_x + cell_len(copy_lbl) + 1;
                spans.push(Span::styled(
                    retry_lbl,
                    Style::default().bg(theme::BG_PILL).fg(theme::INK_SECONDARY),
                ));
                line_hits.push(LineHit {
                    line_idx: header_line_idx,
                    x_offset: retry_x,
                    width: cell_len(retry_lbl),
                    target: ClickTarget::RetryLastTurn,
                });
            }
        }
        lines.push(Line::from(spans));

        for md_line in render_markdown_lines(&msg.body_md, max_width) {
            let mut body_spans = vec![Span::styled("▎ ", Style::default().fg(bar_color))];
            body_spans.extend(md_line.spans);
            lines.push(Line::from(body_spans));
        }
        lines.push(Line::default());
    }

    // Collapsible Tool Activity Surface
    if let Some(activity) = app.folded_activity() {
        let act_line_idx = lines.len();
        append_activity_lines(&activity, app.activity_expanded, &mut lines);
        line_hits.push(LineHit {
            line_idx: act_line_idx,
            x_offset: 0,
            width: content_rect.width,
            target: ClickTarget::ToggleActivity,
        });
        lines.push(Line::default());
    }

    // Streaming live assistant text
    if let Some(live) = &app.live_text {
        let speaker = app
            .active_chat
            .as_ref()
            .and_then(|c| c.persona_name.as_deref())
            .unwrap_or("Assistant");
        lines.push(Line::from(vec![
            Span::styled("▎ ", Style::default().fg(theme::ACCENT)),
            Span::styled(
                format!("{speaker} "),
                Style::default()
                    .fg(theme::ACCENT_BRIGHT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("(streaming…)", Style::default().fg(theme::INK_MUTED)),
        ]));
        for md_line in render_markdown_lines(live, max_width) {
            let mut body_spans = vec![Span::styled("▎ ", Style::default().fg(theme::ACCENT))];
            body_spans.extend(md_line.spans);
            lines.push(Line::from(body_spans));
        }
        lines.push(Line::default());
    }

    // Inline Interactive Approval Card (when push request or choices/ask/workflow is pending)
    if let Some(inline_modal) = app.inline_actionable_modal() {
        append_inline_approval_card(
            &inline_modal,
            content_rect.width,
            &mut lines,
            &mut line_hits,
        );
        lines.push(Line::default());
    }

    // Scroll clamping + follow-bottom
    let viewport_h = content_rect.height as usize;
    let total_lines = lines.len();
    let max_scroll = total_lines.saturating_sub(viewport_h);
    if app.follow_bottom || app.transcript_scroll >= max_scroll {
        app.transcript_scroll = max_scroll;
        if total_lines <= viewport_h {
            app.follow_bottom = true;
        }
    }

    let paragraph = Paragraph::new(lines)
        .style(theme::canvas_style())
        .scroll((app.transcript_scroll as u16, 0));
    frame.render_widget(paragraph, content_rect);

    // Register visible screen hit rects for inline transcript controls
    for hit in line_hits {
        if hit.line_idx < app.transcript_scroll {
            continue;
        }
        let rel_y = hit.line_idx - app.transcript_scroll;
        if rel_y >= viewport_h {
            continue;
        }
        let sx = content_rect.x.saturating_add(hit.x_offset);
        let sy = content_rect.y.saturating_add(rel_y as u16);
        let max_w = (content_rect.x + content_rect.width).saturating_sub(sx);
        let sw = hit.width.min(max_w);
        if sw > 0 {
            app.hit_map.push(Rect::new(sx, sy, sw, 1), hit.target);
        }
    }

    // Subtle right-edge scrollbar
    draw_scrollbar(
        frame,
        Rect::new(area.x + area.width - 1, area.y, 1, area.height),
        total_lines,
        viewport_h,
        app.transcript_scroll,
        app.focus == Focus::Transcript,
    );
}

fn append_activity_lines(
    activity: &vesper_client_store::turn_activity::TaTurnActivity,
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
            format!(" {toggle} Activity: {}", activity.status.phrase),
            Style::default()
                .bg(theme::BG_ACTIVITY)
                .fg(theme::AMBER)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            target,
            Style::default().bg(theme::BG_ACTIVITY).fg(theme::SKY),
        ),
        Span::styled(
            format!("  ({} tool calls · Click or ^T) ", activity.tool_call_count),
            Style::default().bg(theme::BG_ACTIVITY).fg(theme::INK_MUTED),
        ),
    ]));

    if !expanded {
        return;
    }

    if let Some(narration) = &activity.latest_narration {
        out.push(Line::from(Span::styled(
            format!("   │ {}", narration.text),
            Style::default()
                .bg(theme::BG_ACTIVITY)
                .fg(theme::INK_SECONDARY),
        )));
    }

    for step in &activity.steps {
        let (icon, color) = match step.state {
            TaStepState::Done => ("✓", theme::SUCCESS),
            TaStepState::Active => ("●", theme::ACCENT_BRIGHT),
            TaStepState::Failed => ("✗", theme::DANGER),
            TaStepState::Planned => ("○", theme::INK_MUTED),
        };
        let detail = step
            .detail
            .as_deref()
            .map(|d| format!(" — {d}"))
            .unwrap_or_default();
        out.push(Line::from(vec![
            Span::styled(
                format!("   {icon} "),
                Style::default().bg(theme::BG_ACTIVITY).fg(color),
            ),
            Span::styled(
                step.title.clone(),
                Style::default().bg(theme::BG_ACTIVITY).fg(theme::INK_BODY),
            ),
            Span::styled(
                detail,
                Style::default().bg(theme::BG_ACTIVITY).fg(theme::INK_MUTED),
            ),
        ]));
    }

    for sub in &activity.subagents {
        let label = sub.role.as_deref().unwrap_or(&sub.agent_type);
        out.push(Line::from(Span::styled(
            format!("   ↳ subagent {label} ({} calls)", sub.tool_call_count),
            Style::default().bg(theme::BG_ACTIVITY).fg(theme::SKY),
        )));
    }
}

fn append_inline_approval_card(
    modal: &ApprovalModal,
    max_w: u16,
    out: &mut Vec<Line<'static>>,
    hits: &mut Vec<LineHit>,
) {
    let bg = theme::BG_APPROVAL;
    match modal {
        ApprovalModal::Push(p) => {
            let mut header = vec![
                Span::styled("▎ ", Style::default().bg(bg).fg(theme::ACCENT)),
                Span::styled(
                    " PUSH REQUEST ",
                    Style::default()
                        .bg(theme::AMBER_BG)
                        .fg(theme::AMBER)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  {} ", p.branch),
                    Style::default()
                        .bg(bg)
                        .fg(theme::SKY)
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            if let Some(gate) = &p.gate_status {
                header.push(Span::styled(
                    format!("· {gate} "),
                    Style::default().bg(bg).fg(theme::SUCCESS),
                ));
            }
            out.push(Line::from(header));
            out.push(Line::from(vec![
                Span::styled("▎ ", Style::default().bg(bg).fg(theme::ACCENT)),
                Span::styled(
                    truncate_chars(&p.title, max_w.saturating_sub(4) as usize),
                    Style::default().bg(bg).fg(theme::INK_PRIMARY),
                ),
            ]));

            let btn_line = out.len();
            let approve_lbl = " ✓ Approve Push [A] ";
            let details_lbl = " ✦ Details [D] ";
            let decline_lbl = " ✗ Decline [R] ";

            let mut x = 2u16;
            let mut spans = vec![Span::styled(
                "▎ ",
                Style::default().bg(bg).fg(theme::ACCENT),
            )];
            spans.push(Span::styled(
                approve_lbl,
                Style::default()
                    .bg(theme::SUCCESS_BG)
                    .fg(theme::INK_PRIMARY)
                    .add_modifier(Modifier::BOLD),
            ));
            hits.push(LineHit {
                line_idx: btn_line,
                x_offset: x,
                width: cell_len(approve_lbl),
                target: ClickTarget::InlineApprovePush(p.id.clone()),
            });
            x += cell_len(approve_lbl) + 1;
            spans.push(Span::styled(" ", Style::default().bg(bg)));

            spans.push(Span::styled(
                details_lbl,
                Style::default().bg(theme::BG_PILL).fg(theme::INK_BODY),
            ));
            hits.push(LineHit {
                line_idx: btn_line,
                x_offset: x,
                width: cell_len(details_lbl),
                target: ClickTarget::InlineInspectPush(p.id.clone()),
            });
            x += cell_len(details_lbl) + 1;
            spans.push(Span::styled(" ", Style::default().bg(bg)));

            spans.push(Span::styled(
                decline_lbl,
                Style::default().bg(theme::DANGER_BG).fg(theme::DANGER_SOFT),
            ));
            hits.push(LineHit {
                line_idx: btn_line,
                x_offset: x,
                width: cell_len(decline_lbl),
                target: ClickTarget::InlineDeclinePush(p.id.clone()),
            });
            out.push(Line::from(spans));
        }
        ApprovalModal::Choices { card, .. } => {
            out.push(Line::from(vec![
                Span::styled("▎ ", Style::default().bg(bg).fg(theme::ACCENT)),
                Span::styled(
                    " CHOOSE ONE ",
                    Style::default()
                        .bg(theme::BG_PILL_ACCENT)
                        .fg(theme::ACCENT_SOFT)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  {} ", card.question),
                    Style::default().bg(bg).fg(theme::INK_PRIMARY),
                ),
            ]));
            let btn_line = out.len();
            let mut spans = vec![Span::styled(
                "▎ ",
                Style::default().bg(bg).fg(theme::ACCENT),
            )];
            let mut x = 2u16;
            for (idx, opt) in card.options.iter().enumerate() {
                let lbl = format!(" {}. {} ", idx + 1, truncate_chars(&opt.label, 18));
                let w = cell_len(&lbl);
                if x + w > max_w {
                    break;
                }
                spans.push(Span::styled(
                    lbl,
                    Style::default()
                        .bg(theme::BG_PILL)
                        .fg(theme::ACCENT_SOFT)
                        .add_modifier(Modifier::BOLD),
                ));
                hits.push(LineHit {
                    line_idx: btn_line,
                    x_offset: x,
                    width: w,
                    target: ClickTarget::InlinePickChoice(opt.label.clone()),
                });
                x += w + 1;
                spans.push(Span::styled(" ", Style::default().bg(bg)));
            }
            out.push(Line::from(spans));
        }
        ApprovalModal::Ask { spec, .. } => {
            let title = spec.title.as_deref().unwrap_or("Questions");
            out.push(Line::from(vec![
                Span::styled("▎ ", Style::default().bg(bg).fg(theme::ACCENT)),
                Span::styled(
                    " QUESTIONS ",
                    Style::default()
                        .bg(theme::BG_PILL_ACCENT)
                        .fg(theme::ACCENT_SOFT)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  {title} ({} fields) ", spec.fields.len()),
                    Style::default().bg(bg).fg(theme::INK_PRIMARY),
                ),
            ]));
            let btn_line = out.len();
            let open_lbl = " ✎ Answer Questions (^A) ";
            out.push(Line::from(vec![
                Span::styled("▎ ", Style::default().bg(bg).fg(theme::ACCENT)),
                Span::styled(
                    open_lbl,
                    Style::default()
                        .bg(theme::ACCENT_SOLID)
                        .fg(theme::INK_PRIMARY)
                        .add_modifier(Modifier::BOLD),
                ),
            ]));
            hits.push(LineHit {
                line_idx: btn_line,
                x_offset: 2,
                width: cell_len(open_lbl),
                target: ClickTarget::InlineOpenAsk,
            });
        }
        ApprovalModal::WorkflowRun(wf) => {
            out.push(Line::from(vec![
                Span::styled("▎ ", Style::default().bg(bg).fg(theme::ACCENT)),
                Span::styled(
                    " WORKFLOW ",
                    Style::default()
                        .bg(theme::AMBER_BG)
                        .fg(theme::AMBER)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  {} ", wf.workflow_id),
                    Style::default().bg(bg).fg(theme::SKY),
                ),
            ]));
            let btn_line = out.len();
            let start_lbl = " ▶ Start Workflow ";
            out.push(Line::from(vec![
                Span::styled("▎ ", Style::default().bg(bg).fg(theme::ACCENT)),
                Span::styled(
                    start_lbl,
                    Style::default()
                        .bg(theme::SUCCESS_BG)
                        .fg(theme::INK_PRIMARY)
                        .add_modifier(Modifier::BOLD),
                ),
            ]));
            hits.push(LineHit {
                line_idx: btn_line,
                x_offset: 2,
                width: cell_len(start_lbl),
                target: ClickTarget::InlineStartWorkflow {
                    workflow_id: wf.workflow_id.clone(),
                    input: wf.input.clone(),
                },
            });
        }
        ApprovalModal::LocalTool {
            tool_name, summary, ..
        } => {
            out.push(Line::from(vec![
                Span::styled("▎ ", Style::default().bg(bg).fg(theme::ACCENT)),
                Span::styled(
                    " LOCAL TOOL ",
                    Style::default()
                        .bg(theme::AMBER_BG)
                        .fg(theme::AMBER)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  {tool_name} "),
                    Style::default().bg(bg).fg(theme::SKY),
                ),
            ]));
            out.push(Line::from(vec![
                Span::styled("▎ ", Style::default().bg(bg).fg(theme::ACCENT)),
                Span::styled(
                    truncate_chars(summary, max_w.saturating_sub(4) as usize),
                    Style::default().bg(bg).fg(theme::INK_PRIMARY),
                ),
            ]));
        }
    }
}

fn draw_drawer(frame: &mut Frame, app: &mut App, area: Rect) {
    fill_bg(frame, area, theme::BG_SIDEBAR);
    if area.width < 12 || area.height < 4 {
        return;
    }

    app.hit_map.push_scroll_zone(area, ScrollZone::Drawer);
    let hover = app.hover_pos;

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .split(area);

    // Clickable tab row: [ Plan ] [ Run Trace ]
    let tab_area = inset_x(rows[0], 1);
    let plan_lbl = " Plan ";
    let trace_lbl = " Run Trace ";
    let plan_rect = Rect::new(
        tab_area.x,
        tab_area.y,
        cell_len(plan_lbl).min(tab_area.width),
        1,
    );
    let plan_active = app.drawer_tab == DrawerTab::Plan;
    let plan_style = if plan_active {
        Style::default()
            .bg(theme::BG_PILL_ACCENT)
            .fg(theme::ACCENT_SOFT)
            .add_modifier(Modifier::BOLD)
    } else {
        theme::pill_style(
            theme::BG_PILL,
            theme::INK_SECONDARY,
            is_hovered(hover, plan_rect),
        )
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(plan_lbl, plan_style))),
        plan_rect,
    );
    app.hit_map
        .push(plan_rect, ClickTarget::DrawerTab(DrawerTab::Plan));

    let trace_x = plan_rect.x + plan_rect.width + 1;
    if trace_x + cell_len(trace_lbl) <= tab_area.x + tab_area.width {
        let trace_rect = Rect::new(trace_x, tab_area.y, cell_len(trace_lbl), 1);
        let trace_active = app.drawer_tab == DrawerTab::Trace;
        let trace_style = if trace_active {
            Style::default()
                .bg(theme::BG_PILL_ACCENT)
                .fg(theme::ACCENT_SOFT)
                .add_modifier(Modifier::BOLD)
        } else {
            theme::pill_style(
                theme::BG_PILL,
                theme::INK_SECONDARY,
                is_hovered(hover, trace_rect),
            )
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(trace_lbl, trace_style))),
            trace_rect,
        );
        app.hit_map
            .push(trace_rect, ClickTarget::DrawerTab(DrawerTab::Trace));
    }

    draw_h_divider(frame, rows[1]);

    let body = inset_x(rows[2], 1);
    let mut lines: Vec<Line<'static>> = Vec::new();
    match app.drawer_tab {
        DrawerTab::Plan => {
            if let Some(activity) = app.folded_activity()
                && !activity.steps.is_empty()
            {
                let done = activity
                    .steps
                    .iter()
                    .filter(|s| s.state == TaStepState::Done)
                    .count();
                lines.push(Line::from(Span::styled(
                    format!("Progress: {done}/{} steps", activity.steps.len()),
                    Style::default()
                        .fg(theme::INK_SECONDARY)
                        .add_modifier(Modifier::BOLD),
                )));
                lines.push(Line::default());
                for step in &activity.steps {
                    let (icon, color) = match step.state {
                        TaStepState::Done => ("✓", theme::SUCCESS),
                        TaStepState::Active => ("●", theme::ACCENT_BRIGHT),
                        TaStepState::Failed => ("✗", theme::DANGER),
                        TaStepState::Planned => ("○", theme::INK_MUTED),
                    };
                    lines.push(Line::from(vec![
                        Span::styled(format!("{icon} "), Style::default().fg(color)),
                        Span::styled(step.title.clone(), Style::default().fg(theme::INK_BODY)),
                    ]));
                }
            } else {
                lines.push(Line::from(Span::styled(
                    "No active plan steps.",
                    Style::default().fg(theme::INK_MUTED),
                )));
            }
        }
        DrawerTab::Trace => {
            if app.run_events.is_empty() {
                lines.push(Line::from(Span::styled(
                    "No run events yet.",
                    Style::default().fg(theme::INK_MUTED),
                )));
            } else {
                for ev in app.run_events.iter().rev().take(60) {
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("#{} ", ev.seq),
                            Style::default().fg(theme::INK_MUTED),
                        ),
                        Span::styled(ev.event_type.clone(), Style::default().fg(theme::SKY)),
                    ]));
                }
            }
        }
    }

    frame.render_widget(
        Paragraph::new(lines)
            .style(theme::sidebar_style())
            .wrap(Wrap { trim: false })
            .scroll((app.drawer_scroll as u16, 0)),
        body,
    );
}

fn draw_composer(frame: &mut Frame, app: &mut App, area: Rect) {
    let pad_x: u16 = if area.width >= 76 { 2 } else { 1 };
    let card = Rect::new(
        area.x + pad_x,
        area.y,
        area.width.saturating_sub(pad_x * 2),
        area.height,
    );
    if card.width < 12 || card.height < 4 {
        return;
    }

    let focused = app.focus == Focus::Composer;
    let hover = app.hover_pos;
    let border_color = if focused {
        theme::BORDER_FOCUS
    } else {
        theme::BORDER_SUBTLE
    };

    use vesper_client_chat::chat::composer_modes::cc_chat_send_mode_meta;
    let running = app.active_run_id.is_some();
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color).bg(theme::BG_ELEVATED))
        .style(theme::elevated_style());
    let block = if running && let Some(chat) = &app.active_chat {
        block.title(format!(
            " {} · {} ",
            chat.persona_name.as_deref().unwrap_or("Vesper"),
            chat.model.as_deref().unwrap_or("Auto")
        ))
    } else {
        block
    };
    let inner = block.inner(card);
    frame.render_widget(block, card);

    if inner.height < 2 || inner.width < 8 {
        return;
    }

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),
            Constraint::Length(u16::from(running && inner.height >= 3)),
            Constraint::Length(1),
        ])
        .split(inner);

    let text_area = inset_x(rows[0], 1);
    app.hit_map.push(
        text_area,
        ClickTarget::FocusComposer {
            rel_row: 0,
            rel_col: 0,
        },
    );

    let speaker = app
        .active_chat
        .as_ref()
        .and_then(|c| c.persona_name.as_deref())
        .unwrap_or("Vesper");

    let lines: Vec<Line<'static>> = if app.composer.is_empty() {
        let hint = if running {
            cc_chat_send_mode_meta(app.send_mode).hint
        } else if focused {
            format!("Message {speaker}…  type / for commands or @ for personas")
        } else {
            format!("Click here or press i to message {speaker}…")
        };
        vec![Line::from(Span::styled(
            hint,
            Style::default().bg(theme::BG_ELEVATED).fg(theme::INK_MUTED),
        ))]
    } else {
        app.composer
            .lines()
            .iter()
            .map(|l| {
                Line::from(Span::styled(
                    l.clone(),
                    Style::default()
                        .bg(theme::BG_ELEVATED)
                        .fg(theme::INK_PRIMARY),
                ))
            })
            .collect()
    };

    frame.render_widget(
        Paragraph::new(lines)
            .style(theme::elevated_style())
            .wrap(Wrap { trim: false }),
        text_area,
    );

    // Composer clickable footer toolbar
    let foot = inset_x(rows[2], 1);
    let active_label = format!(" {} ↵ ", cc_chat_send_mode_meta(app.send_mode).label);
    let send_lbl = if running {
        active_label.as_str()
    } else {
        " Send ↵ "
    };
    let send_w = cell_len(send_lbl);
    let send_rect = Rect::new(
        foot.x + foot.width.saturating_sub(send_w),
        foot.y,
        send_w.min(foot.width),
        1,
    );
    let hov_send = is_hovered(hover, send_rect);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            send_lbl,
            Style::default()
                .bg(if hov_send {
                    theme::ACCENT
                } else {
                    theme::ACCENT_SOLID
                })
                .fg(theme::INK_PRIMARY)
                .add_modifier(Modifier::BOLD),
        ))),
        send_rect,
    );
    app.hit_map.push(send_rect, ClickTarget::ComposerSend);

    let mode_lbl = format!(" Input: {} ▾ ", app.composer.footer_mode_label());
    let selected = app.send_mode;
    let tools = vec![
        (" @ Persona ".to_string(), ClickTarget::ComposerMention),
        (
            " / Commands ".to_string(),
            ClickTarget::ComposerSlashCommands,
        ),
        (
            " ↗ $EDITOR ^G ".to_string(),
            ClickTarget::ComposerExternalEditor,
        ),
        (mode_lbl, ClickTarget::ComposerToggleInputStyle),
    ];

    let mut paint_row = |row: Rect, left_limit: u16, items: Vec<(String, ClickTarget)>| {
        let mut cx = row.x;

        for (lbl, target) in items {
            let w = cell_len(&lbl);
            if cx + w > left_limit {
                break;
            }
            let rect = Rect::new(cx, row.y, w, 1);
            let hov = is_hovered(hover, rect) || target == ClickTarget::ComposerMode(selected);
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    lbl,
                    theme::pill_style(theme::BG_PILL, theme::INK_SECONDARY, hov),
                ))),
                rect,
            );
            app.hit_map.push(rect, target);
            cx = cx.saturating_add(w + 1);
        }
    };
    let limit = send_rect.x.saturating_sub(1);
    if running {
        let mut actions = vec![(" Stop ^C ".into(), ClickTarget::ComposerStop)];
        for (n, mode) in crate::app::RUNNING_MODES.iter().copied().enumerate() {
            let label = cc_chat_send_mode_meta(mode).label;
            let shortcut = n + 5;
            let text = if foot.width < 70 {
                format!("F{shortcut} {}", label.chars().next().unwrap_or_default())
            } else {
                format!("F{shortcut} {label}")
            };
            actions.push((text, ClickTarget::ComposerMode(mode)));
        }
        paint_row(foot, limit, actions);
        if rows[1].height > 0 {
            paint_row(inset_x(rows[1], 1), foot.right(), tools);
        }
    } else {
        paint_row(foot, limit, tools);
    }
    if focused && text_area.width > 0 && text_area.height > 0 {
        let (row, col) = app.composer.cursor();
        let cx = text_area.x + (col as u16).min(text_area.width.saturating_sub(1));
        let cy = text_area.y + (row as u16).min(text_area.height.saturating_sub(1));
        frame.set_cursor_position((cx, cy));
    }
}

fn draw_keybar(frame: &mut Frame, app: &mut App, area: Rect) {
    fill_bg(frame, area, theme::BG_KEYBAR);
    if area.height == 0 || area.width < 12 {
        return;
    }

    let hover = app.hover_pos;
    let help_lbl = " ? All Keys ";
    let help_w = cell_len(help_lbl);
    let help_rect = Rect::new(
        area.x + area.width.saturating_sub(help_w + 1),
        area.y,
        help_w.min(area.width),
        1,
    );
    let hov_help = is_hovered(hover, help_rect);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            help_lbl,
            theme::keycap_style(theme::INK_BODY, hov_help),
        ))),
        help_rect,
    );
    app.hit_map.push(help_rect, ClickTarget::OpenShortcuts);

    let max_x = help_rect.x.saturating_sub(1);
    let mut cx = area.x + 1;

    if let Some(notice) = &app.status_notice {
        let notice_txt = format!(
            " {} ",
            truncate_chars(notice, max_x.saturating_sub(cx).min(42) as usize)
        );
        let nw = cell_len(&notice_txt).min(max_x.saturating_sub(cx));
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                notice_txt,
                Style::default()
                    .bg(theme::BG_PILL_ACCENT)
                    .fg(theme::ACCENT_SOFT)
                    .add_modifier(Modifier::BOLD),
            ))),
            Rect::new(cx, area.y, nw, 1),
        );
        cx = cx.saturating_add(nw + 1);
    }

    let pending_count = app.pending_approval_count();
    let approve_label = if pending_count > 0 {
        format!("Approve ({pending_count})")
    } else {
        "Approvals".to_string()
    };
    let approve_fg = if pending_count > 0 {
        theme::AMBER
    } else {
        theme::ACCENT_SOFT
    };

    let items: Vec<(&str, String, Color, ClickTarget)> = vec![
        (
            "^K",
            "Palette".to_string(),
            theme::ACCENT_SOFT,
            ClickTarget::OpenPalette,
        ),
        (
            "^L",
            "Sidebar".to_string(),
            theme::ACCENT_SOFT,
            ClickTarget::ToggleSidebar,
        ),
        (
            "^B",
            "Plan".to_string(),
            theme::ACCENT_SOFT,
            ClickTarget::ToggleDrawer,
        ),
        (
            "^A",
            approve_label,
            approve_fg,
            ClickTarget::SidebarApprovalCard,
        ),
        (
            "^T",
            "Tools".to_string(),
            theme::ACCENT_SOFT,
            ClickTarget::ToggleActivity,
        ),
    ];

    for (key, label, key_fg, target) in items {
        let k_txt = format!(" {key} ");
        let l_txt = format!(" {label} ");
        let total_w = cell_len(&k_txt) + cell_len(&l_txt);
        if cx + total_w > max_x {
            break;
        }
        let full_rect = Rect::new(cx, area.y, total_w, 1);
        let hov = is_hovered(hover, full_rect);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(k_txt, theme::keycap_style(key_fg, hov)),
                Span::styled(
                    l_txt,
                    Style::default().bg(theme::BG_KEYBAR).fg(if hov {
                        theme::INK_PRIMARY
                    } else {
                        theme::INK_SECONDARY
                    }),
                ),
            ])),
            full_rect,
        );
        app.hit_map.push(full_rect, target);
        cx = cx.saturating_add(total_w + 1);
    }
}

fn draw_picker_modal(frame: &mut Frame, app: &mut App, area: Rect) {
    let Some(picker) = &app.picker else {
        return;
    };
    app.hit_map.push(area, ClickTarget::ModalBackdrop);

    let popup = centered_rect(76, 68, area);
    frame.render_widget(Clear, popup);
    fill_bg(frame, popup, theme::BG_MODAL);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme::ACCENT).bg(theme::BG_MODAL))
        .style(Style::default().bg(theme::BG_MODAL).fg(theme::INK_BODY))
        .title(Span::styled(
            format!(" ⌘ {} ", picker.kind.title()),
            Style::default()
                .bg(theme::BG_MODAL)
                .fg(theme::ACCENT_SOFT)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.height < 4 || inner.width < 16 {
        return;
    }

    let hover = app.hover_pos;
    // Prevent backdrop dismiss when clicking interior padding inside modal.
    app.hit_map.push(popup, ClickTarget::ModalBody);
    app.hit_map.push_scroll_zone(popup, ScrollZone::Picker);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Category tabs
            Constraint::Length(1), // Search input
            Constraint::Length(1), // Hairline
            Constraint::Min(1),    // Scrollable items
            Constraint::Length(1), // Footer hint
        ])
        .split(inner);

    // Clickable category tabs
    let tab_row = inset_x(chunks[0], 1);
    let mut tx = tab_row.x;
    for kind in PickerKind::ALL_TABS {
        let lbl = format!(" {} ", kind.tab_label());
        let w = cell_len(&lbl);
        if tx + w > tab_row.x + tab_row.width {
            break;
        }
        let rect = Rect::new(tx, tab_row.y, w, 1);
        let active = kind == picker.kind;
        let hov = is_hovered(hover, rect);
        let style = if active {
            Style::default()
                .bg(theme::ACCENT_SOLID)
                .fg(theme::INK_PRIMARY)
                .add_modifier(Modifier::BOLD)
        } else {
            theme::pill_style(theme::BG_PILL, theme::INK_SECONDARY, hov)
        };
        frame.render_widget(Paragraph::new(Line::from(Span::styled(lbl, style))), rect);
        app.hit_map.push(rect, ClickTarget::PickerTab(kind));
        tx = tx.saturating_add(w + 1);
    }

    // Search input line
    let query_area = inset_x(chunks[1], 1);
    let query_line = if picker.query.is_empty() {
        Line::from(vec![
            Span::styled(
                "> ",
                Style::default()
                    .bg(theme::BG_MODAL)
                    .fg(theme::ACCENT_BRIGHT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "Type to filter… (Tab switches category)",
                Style::default().bg(theme::BG_MODAL).fg(theme::INK_MUTED),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(
                "> ",
                Style::default()
                    .bg(theme::BG_MODAL)
                    .fg(theme::ACCENT_BRIGHT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                picker.query.clone(),
                Style::default().bg(theme::BG_MODAL).fg(theme::INK_PRIMARY),
            ),
        ])
    };
    frame.render_widget(Paragraph::new(query_line), query_area);

    draw_h_divider(frame, chunks[2]);

    // Visible items
    let list_area = inset_x(chunks[3], 1);
    let visible = picker.visible_items();
    let max_rows = list_area.height as usize;
    let start_idx = if picker.selected >= max_rows {
        picker.selected + 1 - max_rows
    } else {
        0
    };

    if visible.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "No matches.",
                Style::default().bg(theme::BG_MODAL).fg(theme::INK_MUTED),
            ))),
            list_area,
        );
    } else {
        for (slot, (vis_idx, item)) in visible
            .iter()
            .enumerate()
            .skip(start_idx)
            .take(max_rows)
            .enumerate()
        {
            let row_rect = Rect::new(list_area.x, list_area.y + slot as u16, list_area.width, 1);
            let selected = vis_idx == picker.selected;
            let hov = is_hovered(hover, row_rect);
            let bg = if selected {
                theme::BG_ROW_ACTIVE
            } else if hov {
                theme::BG_ROW_HOVER
            } else {
                theme::BG_MODAL
            };
            fill_bg(frame, row_rect, bg);

            let shortcut_txt = item
                .shortcut
                .as_deref()
                .map(|s| format!(" {s} "))
                .unwrap_or_default();
            let sc_w = cell_len(&shortcut_txt);
            let avail = row_rect.width.saturating_sub(sc_w + 3) as usize;
            let title = truncate_chars(&item.title, avail.min(34));
            let rem = avail.saturating_sub(title.chars().count() + 2);
            let subtitle = truncate_chars(&item.subtitle, rem);

            let marker = if selected { "▸ " } else { "  " };
            let mut spans = vec![
                Span::styled(
                    marker,
                    Style::default()
                        .bg(bg)
                        .fg(theme::ACCENT_BRIGHT)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    title,
                    Style::default()
                        .bg(bg)
                        .fg(if selected {
                            theme::INK_PRIMARY
                        } else {
                            theme::INK_BODY
                        })
                        .add_modifier(if selected {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
            ];
            if !subtitle.is_empty() {
                spans.push(Span::styled(
                    format!("  {subtitle}"),
                    Style::default().bg(bg).fg(theme::INK_MUTED),
                ));
            }
            frame.render_widget(Paragraph::new(Line::from(spans)), row_rect);

            if sc_w > 0 && row_rect.width > sc_w + 4 {
                let sc_rect = Rect::new(row_rect.x + row_rect.width - sc_w, row_rect.y, sc_w, 1);
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        shortcut_txt,
                        Style::default().bg(theme::BG_KEYCAP).fg(theme::ACCENT_SOFT),
                    ))),
                    sc_rect,
                );
            }

            app.hit_map.push(row_rect, ClickTarget::PickerItem(vis_idx));
        }
    }

    // Footer hint
    let hint = match picker.kind {
        PickerKind::SpaceAndChat => {
            "Enter / Click select · ^N new chat · Tab switch category · Esc close"
        }
        _ => "Enter / Click select · Tab switch category · Esc close",
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate_chars(hint, chunks[4].width.saturating_sub(2) as usize),
            Style::default().bg(theme::BG_MODAL).fg(theme::INK_MUTED),
        ))),
        inset_x(chunks[4], 1),
    );
}

fn draw_approval_modal(frame: &mut Frame, app: &mut App, area: Rect) {
    let Some(modal) = &app.approval_modal else {
        return;
    };
    app.hit_map.push(area, ClickTarget::ModalBackdrop);

    let popup = centered_rect(76, 66, area);
    frame.render_widget(Clear, popup);
    fill_bg(frame, popup, theme::BG_MODAL);
    app.hit_map.push(popup, ClickTarget::ModalBody);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme::ACCENT).bg(theme::BG_MODAL))
        .style(Style::default().bg(theme::BG_MODAL).fg(theme::INK_BODY))
        .title(Span::styled(
            format!(" ✦ {} ", modal.title()),
            Style::default()
                .bg(theme::BG_MODAL)
                .fg(theme::AMBER)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.height < 4 || inner.width < 16 {
        return;
    }

    let hover = app.hover_pos;
    let body = inset_x(inner, 1);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(2), Constraint::Length(1)])
        .split(body);

    match modal {
        ApprovalModal::Push(p) => {
            let mut lines: Vec<Line<'static>> = vec![
                Line::from(vec![
                    Span::styled("Branch: ", Style::default().fg(theme::INK_MUTED)),
                    Span::styled(
                        p.branch.clone(),
                        Style::default().fg(theme::SKY).add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("Title:  ", Style::default().fg(theme::INK_MUTED)),
                    Span::styled(p.title.clone(), Style::default().fg(theme::INK_PRIMARY)),
                ]),
            ];
            if let Some(gate) = &p.gate_status {
                lines.push(Line::from(vec![
                    Span::styled("Gates:  ", Style::default().fg(theme::INK_MUTED)),
                    Span::styled(gate.clone(), Style::default().fg(theme::SUCCESS)),
                ]));
            }
            lines.push(Line::default());
            for raw in p
                .body
                .lines()
                .take(rows[0].height.saturating_sub(5) as usize)
            {
                lines.push(Line::from(Span::styled(
                    raw.to_string(),
                    Style::default().fg(theme::INK_BODY),
                )));
            }
            frame.render_widget(
                Paragraph::new(lines)
                    .style(Style::default().bg(theme::BG_MODAL))
                    .wrap(Wrap { trim: false }),
                rows[0],
            );

            // Clickable button bar
            let approve_lbl = " ✓ Approve [Enter/a] ";
            let reject_lbl = " ✗ Reject [r] ";
            let close_lbl = " Esc Close ";
            let mut bx = rows[1].x;

            let a_rect = Rect::new(bx, rows[1].y, cell_len(approve_lbl).min(rows[1].width), 1);
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    approve_lbl,
                    Style::default()
                        .bg(theme::SUCCESS_BG)
                        .fg(theme::INK_PRIMARY)
                        .add_modifier(Modifier::BOLD),
                ))),
                a_rect,
            );
            app.hit_map
                .push(a_rect, ClickTarget::ApprovalApprovePush(p.id.clone()));
            bx += a_rect.width + 1;

            if bx + cell_len(reject_lbl) <= rows[1].x + rows[1].width {
                let r_rect = Rect::new(bx, rows[1].y, cell_len(reject_lbl), 1);
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        reject_lbl,
                        Style::default()
                            .bg(theme::DANGER_BG)
                            .fg(theme::DANGER_SOFT)
                            .add_modifier(Modifier::BOLD),
                    ))),
                    r_rect,
                );
                app.hit_map
                    .push(r_rect, ClickTarget::ApprovalDeclinePush(p.id.clone()));
                bx += r_rect.width + 1;
            }

            if bx + cell_len(close_lbl) <= rows[1].x + rows[1].width {
                let c_rect = Rect::new(bx, rows[1].y, cell_len(close_lbl), 1);
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        close_lbl,
                        theme::pill_style(
                            theme::BG_PILL,
                            theme::INK_SECONDARY,
                            is_hovered(hover, c_rect),
                        ),
                    ))),
                    c_rect,
                );
                app.hit_map.push(c_rect, ClickTarget::ApprovalClose);
            }
        }
        ApprovalModal::Choices { card, selected } => {
            for (idx, opt) in card
                .options
                .iter()
                .enumerate()
                .take(rows[0].height as usize)
            {
                let row_rect = Rect::new(rows[0].x, rows[0].y + idx as u16, rows[0].width, 1);
                let is_sel = idx == *selected;
                let hov = is_hovered(hover, row_rect);
                let bg = if is_sel {
                    theme::BG_ROW_ACTIVE
                } else if hov {
                    theme::BG_ROW_HOVER
                } else {
                    theme::BG_MODAL
                };
                fill_bg(frame, row_rect, bg);
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(
                            format!(" {}. {} ", idx + 1, opt.label),
                            Style::default()
                                .bg(bg)
                                .fg(if is_sel {
                                    theme::INK_PRIMARY
                                } else {
                                    theme::INK_BODY
                                })
                                .add_modifier(if is_sel {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                        Span::styled(
                            opt.detail.clone(),
                            Style::default().bg(bg).fg(theme::INK_MUTED),
                        ),
                    ])),
                    row_rect,
                );
                app.hit_map
                    .push(row_rect, ClickTarget::ApprovalSelectChoice(idx));
            }
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    "Click or press 1-6 / Enter to pick · Esc close",
                    Style::default().bg(theme::BG_MODAL).fg(theme::INK_MUTED),
                ))),
                rows[1],
            );
        }
        ApprovalModal::Ask {
            spec,
            field_idx,
            values,
        } => {
            for (idx, field) in spec.fields.iter().enumerate().take(rows[0].height as usize) {
                let row_rect = Rect::new(rows[0].x, rows[0].y + idx as u16, rows[0].width, 1);
                let active = idx == *field_idx;
                let val = values.get(idx).map(String::as_str).unwrap_or("");
                let bg = if active {
                    theme::BG_ROW_ACTIVE
                } else {
                    theme::BG_MODAL
                };
                fill_bg(frame, row_rect, bg);
                let marker = if active { "▸ " } else { "  " };
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(
                            format!("{marker}{}: ", field.label),
                            Style::default()
                                .bg(bg)
                                .fg(if active {
                                    theme::ACCENT_SOFT
                                } else {
                                    theme::INK_SECONDARY
                                })
                                .add_modifier(if active {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                        Span::styled(
                            val.to_string(),
                            Style::default().bg(bg).fg(theme::INK_PRIMARY),
                        ),
                    ])),
                    row_rect,
                );
                app.hit_map
                    .push(row_rect, ClickTarget::ApprovalSelectAskField(idx));
            }

            let submit_lbl = " ✓ Submit [^S/Enter] ";
            let s_rect = Rect::new(
                rows[1].x,
                rows[1].y,
                cell_len(submit_lbl).min(rows[1].width),
                1,
            );
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    submit_lbl,
                    Style::default()
                        .bg(theme::ACCENT_SOLID)
                        .fg(theme::INK_PRIMARY)
                        .add_modifier(Modifier::BOLD),
                ))),
                s_rect,
            );
            app.hit_map.push(s_rect, ClickTarget::ApprovalSubmitAsk);
        }
        ApprovalModal::WorkflowRun(wf) => {
            let lines = vec![
                Line::from(vec![
                    Span::styled("Workflow: ", Style::default().fg(theme::INK_MUTED)),
                    Span::styled(
                        wf.workflow_id.clone(),
                        Style::default().fg(theme::SKY).add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::default(),
                Line::from(Span::styled(
                    wf.input.clone(),
                    Style::default().fg(theme::INK_BODY),
                )),
            ];
            frame.render_widget(
                Paragraph::new(lines)
                    .style(Style::default().bg(theme::BG_MODAL))
                    .wrap(Wrap { trim: false }),
                rows[0],
            );

            let start_lbl = " ▶ Start Workflow [Enter/y] ";
            let cancel_lbl = " ✗ Cancel [Esc] ";
            let s_rect = Rect::new(
                rows[1].x,
                rows[1].y,
                cell_len(start_lbl).min(rows[1].width),
                1,
            );
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    start_lbl,
                    Style::default()
                        .bg(theme::SUCCESS_BG)
                        .fg(theme::INK_PRIMARY)
                        .add_modifier(Modifier::BOLD),
                ))),
                s_rect,
            );
            app.hit_map.push(s_rect, ClickTarget::ApprovalStartWorkflow);

            let cx = s_rect.x + s_rect.width + 1;
            if cx + cell_len(cancel_lbl) <= rows[1].x + rows[1].width {
                let c_rect = Rect::new(cx, rows[1].y, cell_len(cancel_lbl), 1);
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        cancel_lbl,
                        Style::default().bg(theme::BG_PILL).fg(theme::INK_SECONDARY),
                    ))),
                    c_rect,
                );
                app.hit_map.push(c_rect, ClickTarget::ApprovalClose);
            }
        }
        ApprovalModal::LocalTool {
            tool_name, summary, ..
        } => {
            let lines = vec![
                Line::from(vec![
                    Span::styled("Tool: ", Style::default().fg(theme::INK_MUTED)),
                    Span::styled(
                        tool_name.clone(),
                        Style::default().fg(theme::SKY).add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::default(),
                Line::from(Span::styled(
                    summary.clone(),
                    Style::default().fg(theme::INK_BODY),
                )),
            ];
            frame.render_widget(
                Paragraph::new(lines)
                    .style(Style::default().bg(theme::BG_MODAL))
                    .wrap(Wrap { trim: false }),
                rows[0],
            );
            let hint = " [y/Enter] Allow Once   [s] Allow Session   [n] Deny ";
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    hint,
                    Style::default().bg(theme::BG_PILL).fg(theme::INK_PRIMARY),
                ))),
                rows[1],
            );
        }
    }
}

fn draw_shortcuts_modal(frame: &mut Frame, app: &mut App, area: Rect) {
    app.hit_map.push(area, ClickTarget::ModalBackdrop);

    let popup = centered_rect(76, 72, area);
    frame.render_widget(Clear, popup);
    fill_bg(frame, popup, theme::BG_MODAL);
    app.hit_map.push(popup, ClickTarget::ModalBody);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme::ACCENT).bg(theme::BG_MODAL))
        .style(Style::default().bg(theme::BG_MODAL).fg(theme::INK_BODY))
        .title(Span::styled(
            " ? Vesper Atelier — Shortcuts & Mouse Controls ",
            Style::default()
                .bg(theme::BG_MODAL)
                .fg(theme::ACCENT_SOFT)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.height < 6 || inner.width < 24 {
        return;
    }

    let body = inset_x(inner, 1);
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(3), Constraint::Length(1)])
        .split(body);

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(rows[0]);

    let left_lines = vec![
        shortcut_section("NAVIGATION"),
        shortcut_row("Ctrl-K", "Unified Command Palette"),
        shortcut_row("/", "Open Actions (empty composer)"),
        shortcut_row("Ctrl-N", "Create New Chat"),
        shortcut_row("Alt+1..9", "Jump to Sidebar Chat"),
        shortcut_row("Ctrl-L", "Toggle Left Chats Sidebar"),
        shortcut_row("Ctrl-B", "Toggle Plan / Trace Drawer"),
        shortcut_row("Ctrl-P / H / O", "Persona / Harness / Repo"),
        Line::default(),
        shortcut_section("MOUSE CONTROLS"),
        shortcut_row("Click", "Chats, Space pills, Header pills"),
        shortcut_row("Click", "Inline Approve / Decline / Copy"),
        shortcut_row("Scroll Wheel", "Scroll hovered pane smoothly"),
    ];

    let right_lines = vec![
        shortcut_section("COMPOSER"),
        shortcut_row("Enter", "Send message"),
        shortcut_row("Shift+Enter", "Insert newline (or Ctrl-J)"),
        shortcut_row("Ctrl-G", "Edit draft in $EDITOR"),
        shortcut_row("Esc", "Focus transcript (or Vim Normal)"),
        shortcut_row("Input pill", "Switch Standard / Vim mode"),
        Line::default(),
        shortcut_section("TRANSCRIPT & APPROVALS"),
        shortcut_row("Ctrl-A", "Open active approval modal"),
        shortcut_row("a / r / d", "Approve / Decline / Details"),
        shortcut_row("Ctrl-T / Enter", "Fold or expand tool activity"),
        shortcut_row("y / Ctrl-R", "Copy reply / Retry last turn"),
        shortcut_row("Ctrl-C", "Cancel active run (2x quits)"),
    ];

    frame.render_widget(
        Paragraph::new(left_lines)
            .style(Style::default().bg(theme::BG_MODAL))
            .wrap(Wrap { trim: false }),
        cols[0],
    );
    frame.render_widget(
        Paragraph::new(right_lines)
            .style(Style::default().bg(theme::BG_MODAL))
            .wrap(Wrap { trim: false }),
        cols[1],
    );

    let close_lbl = " Esc / Click to Close ";
    let c_rect = Rect::new(
        rows[1].x + rows[1].width.saturating_sub(cell_len(close_lbl)),
        rows[1].y,
        cell_len(close_lbl).min(rows[1].width),
        1,
    );
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            close_lbl,
            Style::default()
                .bg(theme::BG_PILL_ACCENT)
                .fg(theme::ACCENT_SOFT)
                .add_modifier(Modifier::BOLD),
        ))),
        c_rect,
    );
    app.hit_map.push(c_rect, ClickTarget::ApprovalClose);
}

fn shortcut_section(title: &str) -> Line<'static> {
    Line::from(Span::styled(
        title.to_string(),
        Style::default()
            .bg(theme::BG_MODAL)
            .fg(theme::ACCENT_BRIGHT)
            .add_modifier(Modifier::BOLD),
    ))
}

fn shortcut_row(key: &str, desc: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!(" {key:<13} "),
            Style::default()
                .bg(theme::BG_KEYCAP)
                .fg(theme::ACCENT_SOFT)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" {desc}"),
            Style::default().bg(theme::BG_MODAL).fg(theme::INK_BODY),
        ),
    ])
}

fn draw_scrollbar(
    frame: &mut Frame,
    area: Rect,
    total_lines: usize,
    viewport_h: usize,
    scroll: usize,
    focused: bool,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let track_h = area.height as usize;
    let (thumb_start, thumb_len) = if total_lines <= viewport_h {
        (0, 0)
    } else {
        let len = ((viewport_h * track_h) / total_lines.max(1)).clamp(1, track_h);
        let max_scroll = total_lines.saturating_sub(viewport_h).max(1);
        let max_top = track_h.saturating_sub(len);
        let top = (scroll.min(max_scroll) * max_top) / max_scroll;
        (top, len)
    };

    let thumb_fg = if focused {
        theme::ACCENT
    } else {
        theme::SCROLL_THUMB
    };
    let lines: Vec<Line<'static>> = (0..track_h)
        .map(|y| {
            let in_thumb = thumb_len > 0 && y >= thumb_start && y < thumb_start + thumb_len;
            Line::from(Span::styled(
                if in_thumb { "┃" } else { "│" },
                Style::default().bg(theme::BG_CANVAS).fg(if in_thumb {
                    thumb_fg
                } else {
                    theme::SCROLL_TRACK
                }),
            ))
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

fn fill_bg(frame: &mut Frame, area: Rect, color: Color) {
    let block = Block::default().style(Style::default().bg(color));
    frame.render_widget(block, area);
}

fn draw_v_divider(frame: &mut Frame, area: Rect, bg: Color) {
    let lines: Vec<Line<'static>> = (0..area.height)
        .map(|_| {
            Line::from(Span::styled(
                "│",
                Style::default().bg(bg).fg(theme::BORDER_HAIRLINE),
            ))
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

fn draw_h_divider(frame: &mut Frame, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let line = "─".repeat(area.width as usize);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            line,
            Style::default().fg(theme::BORDER_HAIRLINE),
        ))),
        area,
    );
}

fn inset_x(rect: Rect, pad: u16) -> Rect {
    Rect::new(
        rect.x.saturating_add(pad),
        rect.y,
        rect.width.saturating_sub(pad.saturating_mul(2)),
        rect.height,
    )
}

fn is_hovered(hover: Option<(u16, u16)>, rect: Rect) -> bool {
    hover.is_some_and(|(c, r)| contains(rect, c, r))
}

fn cell_len(s: &str) -> u16 {
    s.chars().count() as u16
}

fn truncate_chars(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max {
        return s.to_string();
    }
    if max == 1 {
        return "…".to_string();
    }
    let mut out: String = s.chars().take(max - 1).collect();
    out.push('…');
    out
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
