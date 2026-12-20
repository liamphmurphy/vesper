use portable_pty::PtySize;
use rio_vt::{
    ansi::CursorShape,
    config::colors::ColorRgb,
    crosswords::{
        Crosswords, CrosswordsSize,
        pos::{Column, Line, Pos},
    },
    event::{EventListener, RioEvent, WindowId, WindowSize},
};
use std::sync::{Arc, Mutex, mpsc};

pub type Grid = Crosswords<Replies>;

#[derive(Clone)]
pub struct Replies(pub(super) super::Queue, pub(crate) Arc<Mutex<PtySize>>);

impl EventListener for Replies {
    fn send_event(&self, event: RioEvent, _: WindowId) {
        let reply = match event {
            RioEvent::PtyWrite(_, text) => text,
            RioEvent::TextAreaSizeRequest(_, format) => {
                let s = self.1.lock().unwrap();
                format(WindowSize {
                    rows: s.rows,
                    cols: s.cols,
                    width: s.pixel_width,
                    height: s.pixel_height,
                })
            }
            RioEvent::ColorRequest(_, 256, format) => format(ColorRgb {
                r: 230,
                g: 232,
                b: 238,
            }),
            RioEvent::ColorRequest(_, 257, format) => format(ColorRgb {
                r: 26,
                g: 28,
                b: 34,
            }),
            // Never let child output read or modify the host clipboard.
            _ => return,
        };
        // A child flooding requests without reading must not block the parser.
        let _ = self.0.try_send(reply.into_bytes());
    }
}

pub fn dimensions(cols: u16, rows: u16) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: cols.saturating_mul(9),
        pixel_height: rows.saturating_mul(20),
    }
}

pub(crate) fn grid(size: PtySize, replies: Replies) -> Grid {
    Crosswords::new(
        CrosswordsSize::new(size.cols.into(), size.rows.into()),
        CursorShape::Block,
        replies,
        WindowId::from(0),
        0,
        10_000,
    )
}

pub fn replay_grid(size: PtySize) -> Grid {
    grid(
        size,
        Replies(
            super::Queue::Local(mpsc::sync_channel(1).0),
            Arc::new(Mutex::new(size)),
        ),
    )
}

pub fn text(grid: &Grid) -> String {
    let top = -(grid.display_offset() as i32);
    grid.bounds_to_string(
        Pos::new(Line(top), Column(0)),
        Pos::new(
            Line(top + grid.screen_lines() as i32 - 1),
            Column(grid.columns() - 1),
        ),
    )
}

// Rio anchors a narrowing reflow at the bottom, even if the cursor is
// still on the first line. Pull newly wrapped lines back into unused rows.
// Only the final size goes to the PTY, so the shell sees one SIGWINCH.
pub fn resize_grid(grid: &mut Grid, size: PtySize) {
    use rio_vt::crosswords::{Mode, square::Square};
    let (cols, rows) = (usize::from(size.cols), usize::from(size.rows));
    let fresh = grid.history_size() == 0
        && cols < grid.columns()
        && !grid.mode().intersects(Mode::ALT_SCREEN | Mode::VI);
    grid.resize(CrosswordsSize::new(cols, rows));
    if !fresh || grid.history_size() == 0 {
        return;
    }
    let last = grid
        .grid
        .cursor
        .pos
        .row
        .0
        .max(grid.grid.saved_cursor.pos.row.0) as usize;
    let spare = ((last + 1)..rows)
        .rev()
        .take(grid.history_size())
        .take_while(|&row| {
            (0..cols).all(|col| grid.grid[Line(row as i32)][Column(col)] == Square::default())
        })
        .count();
    if spare > 0 {
        grid.resize(CrosswordsSize::new(cols, rows - spare));
        grid.resize(CrosswordsSize::new(cols, rows));
    }
}
