//! Compact summary for two-column Markdown status tables. Preserve the default
//! table renderer whenever there are links, formatting or unknown states.
use super::*;
use gpui_kit_assets::IconName as Glyph;
use style::{BLUE, GREEN, ORANGE, RED, VIOLET};

pub(super) struct Checks {
    title: String,
    rows: Vec<(String, String, u32)>,
}
fn status(value: &str) -> Option<u32> {
    Some(match value.to_lowercase().as_str() {
        "passed" | "done" | "complete" | "completed" | "success" => GREEN,
        "needs review" | "pending" | "warning" | "in progress" => ORANGE,
        "error" | "failed" | "blocked" => RED,
        _ => return None,
    })
}
fn cells(row: &Node) -> Option<(&str, &str)> {
    let [left, right] = row.children()?.as_slice() else {
        return None;
    };
    fn text(cell: &Node) -> Option<&str> {
        let [Node::Text(t)] = cell.children()?.as_slice() else {
            return None;
        };
        Some(t.value.trim())
    }
    Some((text(left)?, text(right)?))
}
pub(super) fn parse(node: &Node) -> Option<Checks> {
    let Node::Table(table) = node else {
        return None;
    };
    let (head, body) = table.children.split_first()?;
    if body.is_empty() || body.len() > 30 {
        return None;
    }
    let (title, right) = cells(head)?;
    if !matches!(right.to_lowercase().as_str(), "status" | "result") || title.is_empty() {
        return None;
    }
    let mut rows = vec![];
    for r in body {
        let (name, value) = cells(r)?;
        if name.is_empty() {
            return None;
        }
        rows.push((name.to_owned(), value.to_owned(), status(value)?));
    }
    Some(Checks {
        title: title.to_owned(),
        rows,
    })
}
fn icon(name: &str) -> (Glyph, u32) {
    let s = name.to_lowercase();
    if s.contains("chat") {
        (Glyph::MessageSquare, BLUE)
    } else if s.contains("knowledge") {
        (Glyph::BookOpen, VIOLET)
    } else if s.contains("search") {
        (Glyph::Search, ORANGE)
    } else {
        (Glyph::ListChecks, style::SOFT)
    }
}
pub(super) fn render(checks: &Checks, source: String) -> Div {
    let n = checks.rows.iter().filter(|r| r.2 == GREEN).count();
    let row = || {
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(15.))
            .py_2()
            .min_h(px(47.))
            .text_size(px(13.5))
    };
    let summary = format!("{n} of {} passed", checks.rows.len());
    div()
        .w_full()
        .min_w_0()
        .rounded(px(11.))
        .bg(rgb(crate::shell::SURFACE))
        .border_1()
        .border_color(rgb(crate::shell::BORDER))
        .group("checks")
        .child(
            row()
                .font_weight(FontWeight::SEMIBOLD)
                .child(style::icon(Glyph::ListChecks, MUTED, 16.))
                .child(div().flex_1().min_w_0().child(checks.title.clone()))
                .child(
                    div()
                        .invisible()
                        .group_hover("checks", |d| d.visible())
                        .child(copy("copy-table", "Copy Markdown table", source)),
                )
                .child(muted(summary)),
        )
        .children(checks.rows.iter().map(|(name, label, color)| {
            let (g, c) = icon(name);
            row()
                .border_t_1()
                .border_color(rgb(style::LINE))
                .child(style::icon(g, c, 16.))
                .child(div().min_w_0().flex_1().child(name.clone()))
                .child(style::badge(
                    label.clone(),
                    *color,
                    if *color == GREEN {
                        Glyph::CircleCheck
                    } else if *color == RED {
                        Glyph::CircleX
                    } else {
                        Glyph::CircleAlert
                    },
                ))
        }))
}
