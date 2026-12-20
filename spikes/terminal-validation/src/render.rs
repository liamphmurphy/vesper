//! Main-thread GPUI measurement. Include the GPU readback separately from scene construction.
use crate::session::{Grid, dimensions, replay_grid};
use anyhow::{Result, ensure};
use gpui::{
    App, AppContext, Bounds, Context, FocusHandle, FontWeight, HeadlessAppContext,
    InteractiveElement, IntoElement, KeyDownEvent, Keystroke, ParentElement, Render, Styled,
    TextAlign, TextRun, Window, canvas, fill, font, point, px, rgb, size,
};
use rio_vt::{
    ansi::CursorShape,
    config::colors::{AnsiColor, ColorRgb, Colors, NamedColor, term::List},
    crosswords::{pos::Column, square::Wide, style::StyleFlags},
    performer::handler::Processor,
};
use std::{path::Path, sync::Arc, time::Instant};

#[derive(Clone, Copy)]
struct Theme {
    fg: u32,
    bg: u32,
    scale: f32,
}

impl Theme {
    fn color(self, color: AnsiColor, palette: &List) -> u32 {
        let c = match color {
            AnsiColor::Named(NamedColor::Foreground) => return self.fg,
            AnsiColor::Named(NamedColor::Background) => return self.bg,
            AnsiColor::Named(NamedColor::Green) if self.bg == 0xf6f7fa => return 0x176545,
            AnsiColor::Named(NamedColor::Blue) if self.bg == 0xf6f7fa => return 0x1855a0,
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

struct Frame {
    spans: Vec<Span>,
    cursor: rio_vt::crosswords::pos::CursorState,
    theme: Theme,
}

impl Frame {
    fn snapshot(grid: &Grid, theme: Theme, palette: &List) -> Self {
        let cursor = grid.cursor();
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
                if cursor.content == CursorShape::Block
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

    fn paint(&self, window: &mut Window, cx: &mut App) {
        let scale = self.theme.scale;
        let (w, h) = (px(9. * scale), px(20. * scale));
        let origin = |x: usize, y: usize| point(px(12.) + w * x as f32, px(10.) + h * y as f32);
        for span in &self.spans {
            let pos = origin(span.col, span.row);
            if span.bg != self.theme.bg {
                window.paint_quad(fill(
                    Bounds::new(pos, size(w * span.cells as f32, h)),
                    rgb(span.bg),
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
                color: rgb(span.fg).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window.text_system().shape_line(
                span.text.clone().into(),
                px(15. * scale),
                &[run],
                Some(w),
            );
            line.paint(pos, h, TextAlign::Left, None, window, cx)
                .expect("paint terminal text");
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
        window.paint_quad(fill(Bounds::new(pos, extent), rgb(self.theme.fg)));
    }
}

struct View {
    frame: Arc<Frame>,
    focus: FocusHandle,
    input: Option<std::sync::mpsc::SyncSender<Vec<u8>>>,
}

impl View {
    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = &self.input else { return };
        let key = &event.keystroke;
        let bytes = match key.key.as_str() {
            "escape" => b"\x1b".as_slice(),
            "enter" => b"\r",
            "space" => b" ",
            _ => match key.key_char.as_deref() {
                Some(c) => c.as_bytes(),
                None => return,
            },
        };
        input
            .try_send(bytes.to_vec())
            .expect("deliver simulated editor key");
        cx.stop_propagation();
    }
}

impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frame = self.frame.clone();
        gpui::div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .size_full()
            .bg(rgb(frame.theme.bg))
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, _, window, cx| frame.paint(window, cx),
                )
                .size_full(),
            )
    }
}

pub fn measure(out: &Path) -> Result<()> {
    std::fs::create_dir_all(out)?;
    let mut cx = HeadlessAppContext::with_platform(
        gpui_platform::current_platform(true).text_system(),
        Arc::new(()),
        gpui_platform::current_headless_renderer,
    );
    let palette = List::from(&Colors::default());
    let dark = Theme {
        fg: 0xe6e8ee,
        bg: 0x1a1c22,
        scale: 1.,
    };
    for (width, height, theme) in [
        (760, 360, dark),
        (1016, 310, dark),
        (
            760,
            360,
            Theme {
                fg: 0x16171a,
                bg: 0xf6f7fa,
                scale: 1.,
            },
        ),
        (
            760,
            360,
            Theme {
                fg: 0xffffff,
                bg: 0x000000,
                scale: 1.75,
            },
        ),
    ] {
        let cols = ((width - 24) as f32 / (9. * theme.scale)) as u16;
        let rows = ((height - 20) as f32 / (20. * theme.scale)) as u16;
        let mut grid = replay_grid(dimensions(cols, rows));
        let mut parser = Processor::default();
        let snapshot = |grid: &Grid| Arc::new(Frame::snapshot(grid, theme, &palette));
        let initial = snapshot(&grid);
        let win = cx.open_window(size(px(width as f32), px(height as f32)), |_, cx| {
            cx.new(|cx| View {
                frame: initial,
                focus: cx.focus_handle(),
                input: None,
            })
        })?;
        cx.run_until_parked();
        let mut scene = vec![];
        let mut full = vec![];
        for frame in 0..=51 {
            let mut batch = String::new();
            for i in 0..80 {
                batch += &format!(
                    "\x1b[34m{:04}\x1b[0m   test session::resize_{:03}  ...  \x1b[32mok\x1b[0m\r\n",
                    frame * 80 + i,
                    i
                );
            }
            if frame == 51 {
                batch += "\r\n\x1b[1mUnicode\x1b[0m   東京   e\u{301}   🐚   end\r\n\x1b[7m selected \x1b[0m   \x1b[48;2;39;94;89;38;2;245;255;255m truecolor \x1b[0m\r\n\r\n$ ";
            }
            let start = Instant::now();
            parser.advance(&mut grid, batch.as_bytes());
            let next = snapshot(&grid);
            win.update(&mut cx, |view, _, cx| {
                view.frame = next;
                cx.notify();
            })?;
            cx.update_window(win.into(), |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })?;
            let draw = start.elapsed();
            let image = cx.capture_screenshot(win.into())?;
            if frame == 51 {
                ensure!(
                    image.pixels().any(|p| p.0[..3] == [39, 94, 89]),
                    "expected RGB background missing"
                );
                image.save(out.join(format!("{width}-{:06x}.png", theme.bg)))?;
            } else if frame > 0 {
                scene.push(draw);
                full.push(start.elapsed());
            }
        }
        scene.sort();
        full.sort();
        println!(
            "{width}×{height} {cols}×{rows} bg #{:06x} p95 scene {:?}, through GPU readback {:?}",
            theme.bg, scene[47], full[47]
        );
    }
    Ok(())
}

// Send a real editor a small sequence through GPUI's focused view, including Escape.
pub fn edit(editor: &crate::session::Session, out: &Path) -> Result<()> {
    let mut cx = HeadlessAppContext::with_platform(
        gpui_platform::current_platform(true).text_system(),
        Arc::new(()),
        gpui_platform::current_headless_renderer,
    );
    let palette = List::from(&Colors::default());
    let theme = Theme {
        fg: 0xe6e8ee,
        bg: 0x1a1c22,
        scale: 1.,
    };
    let snapshot = || editor.inspect(|grid| Arc::new(Frame::snapshot(grid, theme, &palette)));
    let win = cx.open_window(size(px(708.), px(380.)), |window, cx| {
        cx.new(|cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            View {
                frame: snapshot(),
                focus,
                input: Some(editor.sender()),
            }
        })
    })?;
    cx.run_until_parked();
    cx.update_window(win.into(), |_, window, cx| window.draw(cx).clear(cx))?;
    for key in ["i", "e", "d", "i", "t", "e", "d", "space", "escape"] {
        let handled = cx.update_window(win.into(), |_, window, cx| {
            window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx)
        })?;
        ensure!(handled, "editor did not receive {key}");
    }
    editor.wait_for("normal mode after Escape", |g| {
        let screen = crate::session::text(g);
        screen.contains("edited terminal fixture")
            && !screen.contains("-- INSERT --")
            && g.cursor().content == CursorShape::Block
    })?;
    win.update(&mut cx, |view, _, cx| {
        view.frame = snapshot();
        cx.notify();
    })?;
    cx.update_window(win.into(), |_, window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    })?;
    cx.capture_screenshot(win.into())?
        .save(out.join("editor.png"))?;
    Ok(())
}
