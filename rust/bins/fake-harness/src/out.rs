//! Stdout/stderr lines and the process-wide state the Go fake keeps in
//! package variables: which CLI it plays, its session and counters, the
//! interrupt/steer/stdin signals goroutines share, and pending JSON-RPC
//! requests waiting on stdin.

use std::collections::{HashMap, VecDeque};
use std::io::Write as _;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard, Once};
use std::time::{Duration, Instant};

use crate::gojson::{J, marshal};

/// The persistent-session protocol, if any (`sessionProto`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proto {
    Legacy,
    ClaudeSession,
    CodexServer,
    AgyAcp,
}

/// What the emitters read and count (Go's package variables).
pub struct State {
    pub session: String,
    pub codex: bool,
    pub agy: bool,
    pub proto: Proto,
    pub effort: String,
    pub items: i64,
    pub agy_step: i64,
    pub agy_tools: HashMap<String, i64>,
    /// `acpPromptID`, the raw id of session/prompt.
    pub acp_prompt_id: Option<String>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    Mutex::new(State {
        session: String::new(),
        codex: false,
        agy: false,
        proto: Proto::Legacy,
        effort: String::new(),
        items: 0,
        agy_step: 0,
        agy_tools: HashMap::new(),
        acp_prompt_id: None,
    })
});

/// Locks the emitter state. A poisoned lock (a panicking thread) still
/// holds usable counters.
pub fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn proto() -> Proto {
    state().proto
}

pub fn session() -> String {
    state().session.clone()
}

// ---------------------------------------------------------------------------
// Output.

fn write_fd(stdout: bool, bytes: &[u8]) {
    let res = if stdout {
        let mut out = std::io::stdout().lock();
        out.write_all(bytes).and_then(|()| out.flush())
    } else {
        std::io::stderr().lock().write_all(bytes)
    };
    if let Err(e) = res
        && e.kind() == std::io::ErrorKind::BrokenPipe
    {
        // Go dies of SIGPIPE writing to a closed stdout or stderr.
        // SAFETY: restoring the default action and raising a signal.
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
            libc::raise(libc::SIGPIPE);
        }
    }
}

/// `fmt.Println(s)`.
pub fn println(s: &str) {
    let mut b = crate::gojson::go_bytes(s);
    b.push(b'\n');
    write_fd(true, &b);
}

/// Writes raw bytes to stderr.
pub fn write_stderr(b: &[u8]) {
    write_fd(false, b);
}

/// `writeOutJSON(v)`: one JSON line.
pub fn write_json(v: &J) {
    println(&marshal(v));
}

// ---------------------------------------------------------------------------
// Signals shared between the stdin reader, signal watcher and the turn.

#[derive(Default)]
pub struct Events {
    pub interrupted: bool,
    pub stdin_closed: bool,
    pub steers: VecDeque<String>,
    /// Pending server-to-client requests by id: `Some` once answered.
    pub pending: HashMap<String, Option<Vec<u8>>>,
    /// The claude session's first user turn has arrived (or stdin ended).
    pub user_ready: bool,
}

pub struct Shared {
    mu: Mutex<Events>,
    cv: Condvar,
}

pub static EV: LazyLock<Shared> = LazyLock::new(|| Shared {
    mu: Mutex::new(Events::default()),
    cv: Condvar::new(),
});

impl Shared {
    pub fn lock(&self) -> MutexGuard<'_, Events> {
        self.mu.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Changes the events and wakes every waiter.
    pub fn update(&self, f: impl FnOnce(&mut Events)) {
        let mut g = self.lock();
        f(&mut g);
        drop(g);
        self.cv.notify_all();
    }

    /// Waits until `done` holds or `timeout` passes (forever with `None`);
    /// returns whether it held.
    pub fn wait(
        &self,
        timeout: Option<Duration>,
        mut done: impl FnMut(&mut Events) -> bool,
    ) -> bool {
        let deadline = timeout.map(|t| Instant::now() + t);
        let mut g = self.lock();
        loop {
            if done(&mut g) {
                return true;
            }
            match deadline {
                None => g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner()),
                Some(d) => {
                    let now = Instant::now();
                    if now >= d {
                        return false;
                    }
                    g = self
                        .cv
                        .wait_timeout(g, d - now)
                        .map(|(g, _)| g)
                        .unwrap_or_else(|e| e.into_inner().0);
                }
            }
        }
    }
}

/// `signalInterrupt()`.
pub fn signal_interrupt() {
    EV.update(|e| e.interrupted = true);
}

pub fn interrupted() -> bool {
    EV.lock().interrupted
}

/// `pushSteer`: a buffered channel of 16 that drops when full.
pub fn push_steer(msg: String) {
    if msg.is_empty() {
        return;
    }
    EV.update(|e| {
        if e.steers.len() < 16 {
            e.steers.push_back(msg);
        }
    });
}

/// `registerPending(id)`.
pub fn register_pending(id: &str) {
    EV.update(|e| {
        e.pending.insert(id.to_string(), None);
    });
}

/// `resolvePending(id, msg)`.
pub fn resolve_pending(id: &str, msg: Vec<u8>) -> bool {
    let mut found = false;
    EV.update(|e| {
        if let Some(slot) = e.pending.get_mut(id)
            && slot.is_none()
        {
            *slot = Some(msg);
            found = true;
        }
    });
    found
}

/// `<-ch` on a pending request: blocks until its answer arrives (forever if
/// it never does, as Go's unclosed channel does).
pub fn await_pending(id: &str) -> Vec<u8> {
    let mut out = Vec::new();
    EV.wait(None, |e| match e.pending.get(id) {
        Some(Some(_)) => {
            out = e.pending.remove(id).flatten().unwrap_or_default();
            true
        }
        _ => false,
    });
    out
}

/// `waitEOFOrTimeout(d)`.
pub fn wait_eof_or_timeout(d: Duration) {
    if proto() == Proto::Legacy {
        return;
    }
    EV.wait(Some(d), |e| e.stdin_closed);
}

// ---------------------------------------------------------------------------
// SIGINT/SIGTERM (`watchSignals`): a handler writes to a pipe a watcher
// thread reads, so the signal interrupts the turn instead of killing it.

static SIG_WRITE_FD: AtomicI32 = AtomicI32::new(-1);
static WATCH: Once = Once::new();

extern "C" fn on_signal(_: libc::c_int) {
    let fd = SIG_WRITE_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let b = 1u8;
        // SAFETY: write(2) is async-signal-safe; the buffer outlives the call.
        unsafe {
            libc::write(fd, (&raw const b).cast(), 1);
        }
    }
}

pub fn watch_signals() {
    WATCH.call_once(|| {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: pipe(2) fills the two-element array.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return;
        }
        SIG_WRITE_FD.store(fds[1], Ordering::Relaxed);
        let read_fd = fds[0];
        std::thread::spawn(move || {
            let mut b = 0u8;
            loop {
                // SAFETY: reading one byte into a live local.
                let n = unsafe { libc::read(read_fd, (&raw mut b).cast(), 1) };
                if n == 1 {
                    signal_interrupt();
                } else if n < 0
                    && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
                {
                    continue;
                } else {
                    return;
                }
            }
        });
        for sig in [libc::SIGINT, libc::SIGTERM] {
            // SAFETY: installing a handler that only calls write(2).
            unsafe {
                let mut sa: libc::sigaction = std::mem::zeroed();
                sa.sa_sigaction = on_signal as *const () as usize;
                sa.sa_flags = libc::SA_RESTART;
                libc::sigemptyset(&raw mut sa.sa_mask);
                libc::sigaction(sig, &raw const sa, std::ptr::null_mut());
            }
        }
    });
}
