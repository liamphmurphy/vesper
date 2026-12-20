//! Live PTY fixture. The reader owns the parser and keeps draining while no view exists.
use std::{
    env,
    io::{Read, Write},
    path::Path,
    sync::{Arc, Condvar, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use rio_vt::{
    ansi::CursorShape,
    config::colors::ColorRgb,
    crosswords::{
        Crosswords, CrosswordsSize,
        pos::{Column, Line, Pos},
    },
    event::{EventListener, RioEvent, WindowId, WindowSize},
    performer::handler::Processor,
};

pub type Grid = Crosswords<Replies>;

#[derive(Clone)]
pub struct Replies(mpsc::SyncSender<Vec<u8>>, Arc<Mutex<PtySize>>);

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

pub fn grid(size: PtySize, replies: Replies) -> Grid {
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
        Replies(mpsc::sync_channel(1).0, Arc::new(Mutex::new(size))),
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
fn resize_grid(grid: &mut Grid, size: PtySize) {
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

struct State {
    grid: Grid,
    done: Option<std::io::Result<()>>,
}

pub struct Session {
    child: Box<dyn Child + Send + Sync>,
    master: Box<dyn MasterPty + Send>,
    input: Replies,
    state: Arc<(Mutex<State>, Condvar)>,
}

impl Session {
    pub fn start(cmd: CommandBuilder, size: PtySize) -> Result<Self> {
        ensure!(size.cols >= 2 && size.rows > 0, "invalid PTY dimensions");
        let pair = native_pty_system().openpty(size)?;
        let mut reader = pair.master.try_clone_reader()?;
        let mut writer = pair.master.take_writer()?;
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(64);
        let input = Replies(tx, Arc::new(Mutex::new(size)));
        let state = Arc::new((
            Mutex::new(State {
                grid: grid(size, input.clone()),
                done: None,
            }),
            Condvar::new(),
        ));
        let shared = state.clone();
        thread::Builder::new()
            .name("pty-input".into())
            .spawn(move || {
                for bytes in rx {
                    if writer.write_all(&bytes).is_err() {
                        break;
                    }
                }
            })?;
        thread::Builder::new()
            .name("pty-output".into())
            .spawn(move || {
                let mut parser = Processor::default();
                let mut buf = [0; 16_384];
                loop {
                    let read = reader.read(&mut buf);
                    let mut state = shared.0.lock().unwrap();
                    match read {
                        Ok(0) => state.done = Some(Ok(())),
                        Ok(n) => parser.advance(&mut state.grid, &buf[..n]),
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) => state.done = Some(Err(e)),
                    }
                    shared.1.notify_all();
                    if state.done.is_some() {
                        break;
                    }
                }
            })?;
        let child = pair
            .slave
            .spawn_command(cmd)
            .context("start terminal child")?;
        Ok(Self {
            child,
            master: pair.master,
            input,
            state,
        })
    }

    pub fn sender(&self) -> mpsc::SyncSender<Vec<u8>> {
        self.input.0.clone()
    }

    pub fn send(&self, bytes: &[u8]) -> Result<()> {
        self.input
            .0
            .try_send(bytes.to_vec())
            .context("terminal input queue unavailable")
    }

    #[cfg(all(test, target_os = "macos"))]
    fn paste(&self, text: &str) -> Result<()> {
        let clean = text.replace('\x1b', "");
        if self.inspect(|g| g.mode().contains(rio_vt::crosswords::Mode::BRACKETED_PASTE)) {
            self.send(format!("\x1b[200~{clean}\x1b[201~").as_bytes())
        } else {
            self.send(clean.replace("\r\n", "\n").replace('\n', "\r").as_bytes())
        }
    }

    pub fn resize(&self, size: PtySize) -> Result<()> {
        ensure!(size.cols >= 2 && size.rows > 0, "invalid PTY dimensions");
        let mut state = self.state.0.lock().unwrap();
        self.master.resize(size)?;
        *self.input.1.lock().unwrap() = size;
        resize_grid(&mut state.grid, size);
        Ok(())
    }

    pub fn inspect<T>(&self, f: impl FnOnce(&Grid) -> T) -> T {
        f(&self.state.0.lock().unwrap().grid)
    }

    pub fn until(&self, marker: &str) -> Result<()> {
        self.wait_for(marker, |grid| text(grid).contains(marker))
    }

    pub fn wait_for(&self, marker: &str, ready: impl Fn(&Grid) -> bool) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut state = self.state.0.lock().unwrap();
        loop {
            if ready(&state.grid) {
                return Ok(());
            }
            if let Some(ref result) = state.done {
                bail!("PTY closed before {marker:?} ({result:?})");
            }
            let now = Instant::now();
            ensure!(now < deadline, "timed out waiting for {marker:?}");
            state = self.state.1.wait_timeout(state, deadline - now).unwrap().0;
        }
    }

    pub fn finish(&mut self) -> Result<()> {
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait()? {
                ensure!(status.success(), "child exited with {status}");
                return Ok(());
            }
            ensure!(
                start.elapsed() < Duration::from_secs(5),
                "child did not exit"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

// Run only against disposable homes. Preserve executable discovery (including Nix)
// without inheriting the runner's service URLs, credentials or session sockets.
pub fn command(program: &str, args: &[&str], home: &Path, cwd: &Path) -> Result<CommandBuilder> {
    ensure!(
        cwd.is_dir(),
        "working directory unavailable: {}",
        cwd.display()
    );
    ensure!(home.is_dir(), "fixture home unavailable");
    if program.contains('/') {
        ensure!(
            Path::new(program).is_file(),
            "executable unavailable: {program}"
        );
    }
    let mut cmd = CommandBuilder::new(program);
    cmd.env_clear();
    cmd.args(args);
    cmd.cwd(cwd);
    cmd.env("HOME", home);
    cmd.env("PATH", env::var_os("PATH").context("PATH unavailable")?);
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("LANG", "en_US.UTF-8");
    cmd.env("SHELL", "/bin/sh");
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rio_vt::{
        crosswords::{
            Mode,
            pos::{Direction, Side},
            search::RegexSearch,
        },
        selection::{Selection, SelectionType},
    };

    #[test]
    fn invalid_paths_and_dimensions_fail_without_changing_a_live_shell() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        assert!(command("/missing/terminal-shell", &[], home, home).is_err());
        assert!(command("/bin/sh", &[], home, &home.join("bad")).is_err());
        let cmd = command(
            "/bin/sh",
            &["-c", "stty size; read -r x; stty size; printf done"],
            home,
            home,
        )?;
        let mut session = Session::start(cmd, dimensions(80, 24))?;
        session.until("24 80")?;
        assert!(session.resize(dimensions(0, 0)).is_err());
        assert_eq!(session.inspect(Grid::columns), 80);
        session.resize(dimensions(94, 19))?;
        session.send(b"\r")?;
        session.until("19 94")?;
        session.until("done")?;
        session.finish()
    }

    #[test]
    fn interactive_login_reads_disposable_dotfiles_and_preserves_path() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        let cwd = home.join("work");
        std::fs::create_dir(&cwd)?;
        std::fs::write(home.join(".profile"), "export PROFILE_MARKER=loaded\n")?;
        let cmd = command("/bin/sh", &["-il"], home, &cwd)?;
        assert_eq!(cmd.get_env("PATH"), env::var_os("PATH").as_deref());
        assert!(cmd.iter_full_env_as_str().all(|(key, _)| matches!(
            key,
            "HOME" | "SHELL" | "PATH" | "LANG" | "TERM" | "COLORTERM"
        )));
        let mut shell = Session::start(cmd, dimensions(100, 24))?;
        shell.send(b"printf '%s-%s' \"$PROFILE_MARKER\" \"${PWD##*/}\"; exit\r")?;
        shell.until("loaded-work")?;
        shell.finish()
    }

    #[test]
    fn output_and_replies_stay_with_their_session() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        let mut query = Session::start(
            command(
                "/bin/sh",
                &[
                    "-c",
                    "stty raw -echo; printf '\\033[6n'; dd bs=1 count=6 2>/dev/null | od -An -tx1 | tr -d ' '",
                ],
                home,
                home,
            )?,
            dimensions(80, 24),
        )?;
        let mut other = Session::start(
            command("/bin/sh", &["-c", "printf other"], home, home)?,
            dimensions(80, 24),
        )?;
        other.until("other")?;
        query.until("1b5b313b3152")?;
        assert!(!query.inspect(text).contains("other"));
        query.finish()?;
        other.finish()
    }

    #[test]
    fn fragmented_unicode_search_selection_and_alternate_screen() {
        let mut g = replay_grid(dimensions(80, 24));
        let mut p = Processor::default();
        for b in "test 東京 e\u{301} 🐚".as_bytes() {
            p.advance(&mut g, &[*b]);
        }
        let mut regex = RegexSearch::new("東京").unwrap();
        let found = g
            .search_next(
                &mut regex,
                Pos::new(Line(0), Column(0)),
                Direction::Right,
                Side::Left,
                None,
            )
            .unwrap();
        let mut sel = Selection::new(SelectionType::Simple, *found.start(), Side::Left);
        sel.update(*found.end(), Side::Right);
        g.selection = Some(sel);
        assert_eq!(g.selection_to_string().unwrap(), "東京");
        let original = text(&g);
        assert!(original.contains("e\u{301} 🐚"));
        p.advance(&mut g, b"\x1b[?1049h\x1b[?2004h\x1b[?1006h");
        assert!(
            g.mode()
                .contains(Mode::ALT_SCREEN | Mode::BRACKETED_PASTE | Mode::SGR_MOUSE)
        );
        p.advance(&mut g, b"editor\x1b[?1049l");
        assert_eq!(text(&g), original);
    }

    #[test]
    fn exit_status_is_observable_and_a_new_shell_can_launch() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        for (script, success) in [("exit 7", false), ("exit 0", true)] {
            let mut s = Session::start(
                command("/bin/sh", &["-c", script], tmp.path(), tmp.path())?,
                dimensions(80, 24),
            )?;
            assert_eq!(s.finish().is_ok(), success);
        }
        Ok(())
    }

    #[test]
    fn first_row_prompt_survives_narrowing_and_widening() {
        let mut g = replay_grid(dimensions(100, 24));
        let mut p = Processor::default();
        let prompt =
            "project $ echo 'a moderately long line typed in a large terminal with space to spare'";
        p.advance(&mut g, prompt.as_bytes());
        for width in [42, 35, 100] {
            resize_grid(&mut g, dimensions(width, 24));
            assert_eq!(g.history_size(), 0);
            assert_eq!(text(&g), prompt);
        }
    }

    #[test]
    fn resize_preserves_content_below_cursor_and_existing_scrollback() {
        let mut g = replay_grid(dimensions(80, 6));
        let mut p = Processor::default();
        p.advance(
            &mut g,
            b"long prompt in a mostly empty terminal\x1b[6;1Hfooter\x1b[1;39H",
        );
        resize_grid(&mut g, dimensions(24, 6));
        assert!(text(&g).contains("footer"));
        p.advance(&mut g, b"\x1b[6;1H\r\nline one\r\nline two");
        let history = g.history_size();
        resize_grid(&mut g, dimensions(20, 6));
        assert!(g.history_size() >= history);
        assert!(text(&g).contains("line two"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn zsh_login_and_bracketed_paste_use_isolated_dotfiles() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        std::fs::write(home.join(".zprofile"), "export LOGIN_VALUE=isolated\n")?;
        std::fs::write(home.join(".zshrc"), "PROMPT='fixture-ready> '\n")?;
        let mut cmd = command("/bin/zsh", &["-il"], home, home)?;
        cmd.env("SHELL", "/bin/zsh");
        cmd.env("ZDOTDIR", home);
        let mut shell = Session::start(cmd, dimensions(90, 24))?;
        shell.until("fixture-ready>")?;
        shell.send(b"echo ready-$LOGIN_VALUE\r")?;
        shell.wait_for("login shell ready for paste", |g| {
            text(g).contains("ready-isolated") && g.mode().contains(Mode::BRACKETED_PASTE)
        })?;
        shell.paste("printf '%s' 'hello\nworld' > sample")?;
        shell.until("> sample")?;
        shell.send(b"\rexit\r")?;
        shell.finish()?;
        assert_eq!(
            std::fs::read_to_string(home.join("sample"))?,
            "hello\nworld"
        );
        Ok(())
    }
}
