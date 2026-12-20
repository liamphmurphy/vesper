# Native terminal on macOS

This standalone Wave 1A probe runs Rio 0.5.32, portable-pty 0.9.0 and GPUI 0.3.0.
It has its own lockfile. No installed Vesper app, service, user data or
provider credentials are needed. It can coexist with the earlier Linux spike
in `spikes/native-terminal`. That spike was absent from the Mac checkout, so
these measurements cover an independent implementation.

## Reproduce

Use the repository toolchain on a Mac with Metal. Put Neovim, tmux, less,
fzf, lazygit, git and the usual Unix tools on PATH for the application run.
The tests and default run work without the five terminal applications.

```sh
cd spikes/terminal-validation
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
TERMINAL_CAPTURE_DIR=target/frames cargo run --locked --release -- --hidden --apps
```

The executable runs the GPUI checks on the main thread. Omitting
`TERMINAL_CAPTURE_DIR` skips rendering and sends editor bytes directly.
The default run times 100 request/echo pairs through raw cat on a PTY,
including the wait for the parsed token to become observable. The shell
fixtures use a temporary HOME, an explicit environment and a private tmux
socket. Only disposable files and a new empty Git repository are edited.

## Shared desktop runtime

The probe now exercises the same `vesper-terminal` crate as GPUI. The
`validation` feature adds blocking measurement helpers only. Session
ownership and teardown live in `rust/vesper-gpui/terminal`. Run the runtime
and window lifecycle checks from the repository root.

```sh
cargo test --locked --manifest-path rust/vesper-gpui/Cargo.toml -p vesper-terminal
cargo test --locked --manifest-path rust/vesper-gpui/Cargo.toml -p vesper-gpui --features snapshots host_terminal_survives_navigation
```

The desktop window initializes an empty registry. Only an explicit launch
starts a process. A pane can subscribe, hide and subscribe again without
changing the PID or destination. A nonblocking worker handles input and
output together. It checks for a dead child every 250 ms when idle, even
when a descendant still holds the slave. Closing signals the worker and
app quit waits for cleanup. The registry keeps the final grid and exit
status until close or successful restart. A restarted shell gets a fresh
ID, so stale input and close requests cannot reach it. No terminal data
is added to the saved desktop snapshot.

This milestone adds no visible entry point. The tab strip, confirmation
dialogs, shortcut handling and placement preferences belong to the
following UI work.

## Original Mac baseline

Apple silicon, Rust 1.100.1, Xcode 27.3, Metal offscreen rendering. All
eight tests and the five application checks passed in ten consecutive runs.
Neovim 0.12.6 received simulated GPUI keys in a focused view, entered insert
mode, returned to normal mode with Escape and saved the expected edit after
resize. tmux 3.8 reported the resized pane dimensions. less navigated to the
last line, fzf selected the filtered result and lazygit displayed the fixture
repository. Shell tests include interactive login, isolated zsh startup files,
multiline bracketed paste, invalid paths, exit and relaunch.

Each frame contains 80 new colored log lines. The figures below are medians
of ten runs' p95 times, each based on 50 measured frames following a warmup.
They include parsing, grid extraction, shaping, GPUI draw, Metal rasterization
and synchronous image readback. PNG encoding and fixture generation are
outside the timer. The release build uses a fixed cell size and sample colors.

| Terminal size in points | Grid | Appearance | Through readback |
| --- | --- | --- | --- |
| 760 × 360 | 81 × 17 | Dark | 1.96 ms |
| 1016 × 310 | 110 × 14 | Dark | 1.85 ms |
| 760 × 360 | 81 × 17 | Light | 1.70 ms |
| 760 × 360 | 46 × 9 | High contrast, 175% text | 1.62 ms |

The median p95 for PTY echo to observed grid was 29 µs. Physical keyboard,
window compositor, display refresh and input method latency remain unmeasured.

A separate run drained 20,000 lines in each of eight hidden 100 × 24 sessions.
Each retained 10,000 history lines. Host RSS grew by about 136 KiB per empty
session and 9.5 MiB per full session. These are rough process deltas, including
allocator effects and excluding children. Host CPU time stayed unchanged at
the resolution of ps over two idle seconds. The original reader waited on blocking I/O
without painting. Test longer idle periods and many active tabs before setting
a desktop memory budget.

## Findings to carry into the desktop

- Narrowing a long first-row prompt from 100 to 42 columns pushed two lines
  into Rio history. The resize helper borrows only untouched trailing rows
  on a fresh primary grid. It leaves existing history and alternate screens
  alone and sends only the actual dimensions to the PTY. Keep testing complex
  reflows, saved cursors and scroll anchors during integration.
- Filtered results, terminal modes and editor redraws arrive asynchronously.
  Wait for the expected state before sending the next key.
- Each PTY has its own bounded input queue, parser, replies and history.
  The probe only implements the key and color subset needed for these checks.
  It ignores clipboard escape requests. A shipping view still needs to
  surface input backpressure, preserve per-tab state and confirm close.
- Use the desktop palette and accessibility settings when integrating.
  Inspect native keyboard layouts, IME, clipboard, mouse reporting, Nerd Font
  fallback, selection painting and real presentation timing in a window.
  No production console path, harness, remote destination or package changed.
  Reconcile with the earlier spike and check distribution licenses and Linux
  behavior before selecting a shipping engine.
