//! Snapshot grid cells while locked. Shape and paint on the GPUI thread.
use super::*;
use rio_vt::{
    ansi::CursorShape,
    config::colors::{AnsiColor, ColorRgb, Colors, NamedColor, term::List},
    crosswords::{pos::Column, square::Wide, style::StyleFlags},
};
use vesper_terminal::{Grid, Session, rio_vt};

#[derive(Clone, Copy)]
struct Theme {
    fg: u32,
    bg: u32,
    scale: f32,
    focused: bool,
}

impl Theme {
    fn color(self, color: AnsiColor, palette: &List) -> u32 {
        let c = match color {
            AnsiColor::Named(NamedColor::Foreground) => return self.fg,
            AnsiColor::Named(NamedColor::Background) => return self.bg,
            AnsiColor::Named(NamedColor::Green) if !palette::dark() => {
                return palette::raw(style::GREEN);
            }
            AnsiColor::Named(NamedColor::Blue) if !palette::dark() => {
                return palette::raw(style::BLUE);
            }
            AnsiColor::Named(n) => ColorRgb::from_color_arr(palette[n]),
            AnsiColor::Indexed(i) => ColorRgb::from_color_arr(palette[i as usize]),
            AnsiColor::Spec(c) => c,
        };
        u32::from_be_bytes([0, c.r, c.g, c.b])
    }
}

struct Span {
    row: usize,
    col: usize,
    cells: usize,
    text: String,
    fg: u32,
    bg: u32,
    bold: bool,
}

pub(super) struct Frame {
    spans: Vec<Span>,
    cursor: rio_vt::crosswords::pos::CursorState,
    theme: Theme,
}

impl Frame {
    fn snapshot(grid: &Grid, theme: Theme, palette: &List) -> Self {
        let cursor = grid.cursor();
        let offset = grid.display_offset() as i32;

        let selected = grid.selection.as_ref().and_then(|s| s.to_range(grid));
        let mut spans: Vec<Span> = vec![];
        for (row, line) in grid.visible_rows().iter().enumerate() {
            let mut join = false;
            for col in 0..grid.columns() {
                let cell = line[Column(col)];
                if matches!(cell.wide(), Wide::Spacer | Wide::LeadingSpacer) {
                    continue;
                }
                let style = grid.grid.style_of(&cell);
                let mut fg = theme.color(style.fg, palette);
                let mut bg = theme.color(style.bg, palette);
                if style.flags.contains(StyleFlags::INVERSE) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if selected.as_ref().is_some_and(|r| {
                    r.contains(rio_vt::crosswords::pos::Pos::new(
                        rio_vt::crosswords::pos::Line(row as i32 - offset),
                        Column(col),
                    ))
                }) {
                    (fg, bg) = (palette::raw(TEXT), palette::raw(style::SELECTED));
                }
                if theme.focused
                    && cursor.content == CursorShape::Block
                    && cursor.pos.row.0 == row as i32
                    && cursor.pos.col.0 == col
                {
                    (fg, bg) = (theme.bg, theme.fg);
                }
                let ch = if style.flags.contains(StyleFlags::HIDDEN) || cell.c() == '\0' {
                    ' '
                } else {
                    cell.c()
                };
                if ch == ' ' && bg == theme.bg {
                    join = false;
                    continue;
                }
                let bold = style.flags.contains(StyleFlags::BOLD);
                let ascii = ch.is_ascii() && !cell.has_extras() && cell.wide() == Wide::Narrow;
                // Pin fallback glyphs to their own cells so they cannot shift following text.
                if ascii
                    && join
                    && let Some(last) = spans.last_mut()
                    && (fg, bg, bold) == (last.fg, last.bg, last.bold)
                    && last.col + last.cells == col
                {
                    last.text.push(ch);
                    last.cells += 1;
                    continue;
                }
                let mut text = ch.to_string();
                if !style.flags.contains(StyleFlags::HIDDEN)
                    && let Some(extra) = cell
                        .extras_id_checked()
                        .and_then(|id| grid.grid.extras_table.get(id))
                {
                    text.extend(extra.zerowidth.iter());
                }
                spans.push(Span {
                    row,
                    col,
                    cells: if cell.is_wide() { 2 } else { 1 },
                    text,
                    fg,
                    bg,
                    bold,
                });
                join = ascii;
            }
        }
        Self {
            spans,
            cursor,
            theme,
        }
    }

    pub(super) fn paint(&self, at: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let scale = self.theme.scale;
        let (w, h) = (px(8.5 * scale), px(20. * scale));
        let origin = |x: usize, y: usize| at + point(px(12.) + w * x as f32, px(8.) + h * y as f32);
        for span in &self.spans {
            let pos = origin(span.col, span.row);
            if span.bg != self.theme.bg {
                window.paint_quad(fill(
                    Bounds::new(pos, size(w * span.cells as f32, h)),
                    gpui::rgb(span.bg),
                ));
            }
            let mut face = font(if cfg!(target_os = "macos") {
                "Menlo"
            } else {
                "monospace"
            });
            if span.bold {
                face.weight = FontWeight::BOLD;
            }
            let run = TextRun {
                font: face,
                len: span.text.len(),
                color: gpui::rgb(span.fg).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window.text_system().shape_line(
                span.text.clone().into(),
                px(14. * scale),
                &[run],
                Some(w),
            );
            let _ = line.paint(pos, h, TextAlign::Left, None, window, cx);
        }
        if !self.theme.focused || self.cursor.pos.row.0 < 0 {
            return;
        }
        let mut pos = origin(self.cursor.pos.col.0, self.cursor.pos.row.0.max(0) as usize);
        let thick = px(2. * scale);
        let extent = match self.cursor.content {
            CursorShape::Underline => {
                pos.y += h - thick;
                size(w, thick)
            }
            CursorShape::Beam => size(thick, h),
            _ => return,
        };
        window.paint_quad(fill(Bounds::new(pos, extent), gpui::rgb(self.theme.fg)));
    }
}

pub(super) fn cell(bounds: Bounds<Pixels>, p: Point<Pixels>, scale: f32) -> (usize, usize) {
    let delta = p - bounds.origin;
    (
        ((f32::from(delta.x) - 12.) / (8.5 * scale)) as usize,
        ((f32::from(delta.y) - 8.) / (20. * scale)) as usize,
    )
}

pub(super) fn snapshot(
    session: &Session,
    bounds: Bounds<Pixels>,
    focused: bool,
    w: &Window,
) -> Option<Frame> {
    let scale = f32::from(w.rem_size()) / 16.;
    let (cols, rows) = cell(
        bounds,
        bounds.bottom_right() - point(px(12.), px(8.)),
        scale,
    );
    if cols < 2 || rows < 1 {
        return None;
    }
    let mut size = vesper_terminal::dimensions(cols.min(2048) as u16, rows.min(1024) as u16);
    size.pixel_width = (size.cols as f32 * 8.5 * scale) as u16;
    size.pixel_height = (size.rows as f32 * 20. * scale) as u16;
    let current = session.size();
    if (
        current.cols,
        current.rows,
        current.pixel_width,
        current.pixel_height,
    ) != (size.cols, size.rows, size.pixel_width, size.pixel_height)
        && session.status() == Status::Running
    {
        let _ = session.resize(size);
    }
    let theme = Theme {
        fg: palette::raw(TEXT),
        bg: palette::raw(SIDE),
        scale,
        focused,
    };
    let colors = List::from(&Colors::default());
    let frame = session.inspect(|grid| Frame::snapshot(grid, theme, &colors));
    Some(frame)
}
