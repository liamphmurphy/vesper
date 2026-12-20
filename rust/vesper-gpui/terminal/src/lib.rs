//! Local Unix terminal sessions. A pane borrows a session by ID. Only the
//! workspace owns processes, and no session contents are serialized.
#[cfg(feature = "validation")]
use std::{
    sync::Condvar,
    time::{Duration, Instant},
};
mod grid;
mod host;
mod remote;
pub use host::{Launch, Program, validate_ssh};
pub use remote::{Frame, RemoteIo};
mod tabs;
pub use rio_vt;
pub use tabs::{Pane, Tab, Tabs, Target};
#[cfg(test)]
mod tests;
mod worker;

use anyhow::{Context, Result, ensure};
use async_channel::{Receiver, Sender};
pub use grid::{Grid, dimensions, replay_grid, resize_grid, text};
pub use host::{Close, HostShell, SessionId, Sessions};
pub use portable_pty::PtySize;
use portable_pty::{CommandBuilder, MasterPty, native_pty_system};
use std::{
    io::Write,
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::{Arc, Mutex, mpsc},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Running,
    Exited { code: u32, signal: Option<String> },
    Failed(String),
}

struct State {
    grid: Grid,
    status: Status,
    master: Option<Box<dyn MasterPty + Send>>,
    redraw: Option<Sender<()>>,
    activity: Option<(Sender<()>, bool)>,
}

impl State {
    fn changed(&mut self) {
        if let Some((tx, reported)) = &mut self.activity
            && (!*reported || self.status != Status::Running)
        {
            *reported = true;
            let _ = tx.try_send(());
        }
        if let Some(tx) = &self.redraw {
            // One pending frame is sufficient, even across a burst of output.
            let _ = tx.try_send(());
        }
    }
}

struct Shared {
    state: Mutex<State>,
    #[cfg(feature = "validation")]
    changed: Condvar,
}

/// A writer is tied to a single launch. It cannot address a replacement process.
#[derive(Clone)]
enum Queue {
    Local(mpsc::SyncSender<Vec<u8>>),
    Remote(Sender<Frame>, Arc<std::sync::atomic::AtomicBool>),
}
impl Queue {
    fn try_send(&self, bytes: Vec<u8>) -> Result<()> {
        match self {
            Self::Local(tx) => tx.try_send(bytes).map_err(|e| match e {
                mpsc::TrySendError::Full(_) => anyhow::anyhow!("terminal input queue full"),
                mpsc::TrySendError::Disconnected(_) => anyhow::anyhow!("terminal has exited"),
            }),
            Self::Remote(tx, ready) => {
                ensure!(
                    ready.load(std::sync::atomic::Ordering::Acquire),
                    "Remote shell is not connected. Input discarded."
                );
                tx.try_send(Frame::Input(bytes)).map_err(|_| {
                    anyhow::anyhow!("Remote shell disconnected or busy. Input discarded.")
                })
            }
        }
    }
}
#[derive(Clone)]
pub struct Input {
    queue: Queue,
    wake: Option<Arc<UnixStream>>,
}

impl Input {
    pub fn try_send(&self, bytes: Vec<u8>) -> Result<()> {
        ensure!(bytes.len() <= 64 * 1024, "terminal input exceeds 64 KiB");
        if bytes.is_empty() {
            return Ok(());
        }
        self.queue.try_send(bytes)?;
        let Some(wake) = &self.wake else {
            return Ok(());
        };
        // A full wake pipe already guarantees a readable event.
        match (&**wake).write(&[1]) {
            Err(e) if e.kind() != std::io::ErrorKind::WouldBlock => Err(e.into()),
            _ => Ok(()),
        }
    }
}

pub struct Session {
    input: Input,
    size: Arc<Mutex<PtySize>>,
    shared: Arc<Shared>,
    pid: u32,
    finished: Receiver<()>,
    stop: Option<Receiver<()>>,
}

fn validate(size: PtySize) -> Result<()> {
    ensure!(
        (2..=2048).contains(&size.cols) && (1..=1024).contains(&size.rows),
        "invalid terminal dimensions"
    );
    Ok(())
}

impl Session {
    /// The caller supplies a trusted local command. Host launches use HostShell.
    pub fn start(cmd: CommandBuilder, size: PtySize) -> Result<Self> {
        validate(size)?;
        let pair = native_pty_system().openpty(size)?;
        let io = worker::nonblocking(&*pair.master)?;
        let (wake, events) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        events.set_nonblocking(true)?;
        let (tx, rx) = mpsc::sync_channel(64);
        let size = Arc::new(Mutex::new(size));
        let replies = grid::Replies(Queue::Local(tx.clone()), size.clone());
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                grid: grid::grid(*size.lock().unwrap(), replies),
                status: Status::Running,
                master: Some(pair.master),
                redraw: None,
                activity: None,
            }),
            #[cfg(feature = "validation")]
            changed: Condvar::new(),
        });
        let child = worker::Child(
            pair.slave
                .spawn_command(cmd)
                .context("start local terminal")?,
        );
        drop(pair.slave);
        let pid = child
            .0
            .process_id()
            .context("local terminal has no process ID")?;
        let (complete, finished) = async_channel::bounded(1);
        let state = shared.clone();
        std::thread::Builder::new()
            .name(format!("terminal-{pid}"))
            .spawn(move || {
                worker::run(child, io, events, rx, state);
                let _ = complete.try_send(());
            })?;
        Ok(Self {
            input: Input {
                queue: Queue::Local(tx),
                wake: Some(Arc::new(wake)),
            },
            size,
            shared,
            pid,
            finished,
            stop: None,
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }
    pub fn status(&self) -> Status {
        self.shared.state.lock().unwrap().status.clone()
    }
    pub fn size(&self) -> PtySize {
        *self.size.lock().unwrap()
    }
    pub fn sender(&self) -> Input {
        self.input.clone()
    }
    pub fn send(&self, bytes: &[u8]) -> Result<()> {
        self.input.try_send(bytes.to_vec())
    }

    pub fn paste(&self, text: &str) -> Result<()> {
        ensure!(text.len() <= 64 * 1024, "paste exceeds 64 KiB");
        let clean = text.replace('\x1b', "");
        if self.inspect(|g| g.mode().contains(rio_vt::crosswords::Mode::BRACKETED_PASTE)) {
            self.send(format!("\x1b[200~{clean}\x1b[201~").as_bytes())
        } else {
            self.send(clean.replace("\r\n", "\n").replace('\n', "\r").as_bytes())
        }
    }

    /// Each presentation gets a new subscription and an initial frame.
    pub fn show(&self) -> Receiver<()> {
        let (tx, rx) = async_channel::bounded(1);
        let mut state = self.shared.state.lock().unwrap();
        state.activity = None;
        state.redraw = Some(tx);
        state.changed();
        rx
    }
    pub fn hide(&self) {
        let mut state = self.shared.state.lock().unwrap();
        state.redraw = None;
        state.activity = None;
    }

    /// Notify an inactive tab once for output and again at exit, without
    /// scheduling a redraw for every subsequent chunk.
    pub fn watch_activity(&self) -> Receiver<()> {
        let (tx, rx) = async_channel::bounded(1);
        let mut state = self.shared.state.lock().unwrap();
        state.redraw = None;
        state.activity = Some((tx, false));
        rx
    }

    pub fn select(&self, col: usize, row: usize, extend: bool) {
        use rio_vt::{
            crosswords::pos::{Column, Line, Pos, Side},
            selection::{Selection, SelectionType},
        };
        let mut state = self.shared.state.lock().unwrap();
        let g = &mut state.grid;
        let pos = Pos::new(
            Line(row.min(g.screen_lines() - 1) as i32 - g.display_offset() as i32),
            Column(col.min(g.columns() - 1)),
        );
        if extend {
            if let Some(sel) = &mut g.selection {
                sel.update(pos, Side::Right);
            }
        } else {
            g.selection = Some(Selection::new(SelectionType::Simple, pos, Side::Left));
        }
        state.changed();
    }

    pub fn follow(&self) {
        let mut state = self.shared.state.lock().unwrap();
        let g = &mut state.grid;
        if g.selection.take().is_some() || g.display_offset() != 0 {
            g.scroll_display(rio_vt::crosswords::grid::Scroll::Bottom);
            state.changed();
        }
    }

    pub fn resize(&self, size: PtySize) -> Result<()> {
        validate(size)?;
        let mut state = self.shared.state.lock().unwrap();
        if let Queue::Remote(tx, _) = &self.input.queue {
            tx.try_send(Frame::Resize(size.cols, size.rows))
                .map_err(|_| anyhow::anyhow!("Remote shell disconnected or busy"))?;
        } else {
            state
                .master
                .as_ref()
                .context("terminal has exited")?
                .resize(size)?;
        }
        *self.size.lock().unwrap() = size;
        resize_grid(&mut state.grid, size);
        state.changed();
        Ok(())
    }

    pub fn scroll(&self, lines: i32) {
        let mut state = self.shared.state.lock().unwrap();
        state
            .grid
            .scroll_display(rio_vt::crosswords::grid::Scroll::Delta(lines));
        state.changed();
    }

    /// Copy a visible snapshot here. Shape and paint only after returning.
    pub fn inspect<T>(&self, f: impl FnOnce(&Grid) -> T) -> T {
        f(&self.shared.state.lock().unwrap().grid)
    }

    pub fn close(self) -> Receiver<()> {
        self.finished.clone()
    }

    // Blocking helpers for test and benchmark callers only.
    #[cfg(feature = "validation")]
    pub fn until(&self, marker: &str) -> Result<()> {
        self.wait_for(marker, |g| text(g).contains(marker))
    }

    #[cfg(feature = "validation")]
    pub fn wait_for(&self, marker: &str, ready: impl Fn(&Grid) -> bool) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut state = self.shared.state.lock().unwrap();
        loop {
            if ready(&state.grid) {
                return Ok(());
            }
            ensure!(
                state.status == Status::Running,
                "terminal closed before {marker:?}"
            );
            let now = Instant::now();
            ensure!(now < deadline, "timed out waiting for {marker:?}");
            state = self
                .shared
                .changed
                .wait_timeout(state, deadline - now)
                .unwrap()
                .0;
        }
    }

    #[cfg(feature = "validation")]
    pub fn finish(&mut self) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut state = self.shared.state.lock().unwrap();
        while state.status == Status::Running {
            let now = Instant::now();
            ensure!(now < deadline, "child did not exit");
            state = self
                .shared
                .changed
                .wait_timeout(state, deadline - now)
                .unwrap()
                .0;
        }
        match &state.status {
            Status::Exited {
                code: 0,
                signal: None,
            } => Ok(()),
            other => anyhow::bail!("terminal ended with {other:?}"),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Wakes a blocked poll even if a stale view retains its Input handle.
        if let Some(wake) = &self.input.wake {
            let _ = wake.shutdown(Shutdown::Both);
        }
        if let Some(stop) = &self.stop {
            stop.close();
        }
        if let Queue::Remote(tx, ready) = &self.input.queue {
            ready.store(false, std::sync::atomic::Ordering::Release);
            tx.close();
        }
    }
}
