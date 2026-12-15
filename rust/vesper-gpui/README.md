# Vesper GPUI desktop prototype

This standalone Cargo workspace opens a native GPUI window. It uses sample
messages in memory. The blue arrow appends a local message. Closing the
window discards the messages, drafts and Knowledge note. The prototype
doesn't read the installed app's data or credentials.

## Build and run

Use Rust 1.100 or newer. The repository's 1.99.1 pin predates the
`trim_prefix` API used by gpui-macros 0.3.0. With rustup, select stable
for these commands only.

```sh
cd rust/vesper-gpui
cargo +stable build --locked
cargo +stable run --locked
```

Tested on Apple Silicon with macOS 27.2.1 and rustc 1.100.1. The macOS
platform needs the `font-kit` feature for text, even when icon rendering
works. Runtime shaders avoid a separate Metal compiler invocation.
Linux enables X11 and Wayland. Its native dependencies, build and window
are still unverified.

## Check the desktop shell

1. Type a draft. Switch to Knowledge, select the text, paste and undo.
   Use Back to return to the draft. The draft should still be editable.
2. Click + and add a message containing fenced code. Its first line
   becomes the tab title. Open the inspector to check the code block
   count from Vesper's Markdown parser. The transcript itself uses GPUI
   Component's selectable Markdown renderer.
3. Use search to filter the sidebar by tab title. Check the active tab,
   separate breadcrumb and composer when resizing the window.

```sh
cargo +stable test --locked --features snapshots
cargo +stable clippy --locked --all-targets --features snapshots -- -D warnings
VESPER_GPUI_SNAPSHOT=target/desktop.png cargo +stable run --locked --features snapshots
VESPER_GPUI_NARROW=1 VESPER_GPUI_SNAPSHOT=target/narrow.png cargo +stable run --locked --features snapshots
```

The snapshot commands open the sample window, save its GPUI scene, and
quit. They omit the system traffic lights and window shadow. Check text
in the tab strip, sidebar, code fence and composer at both 1160 and 760
points wide. The dark colors come from the macOS preset in
`vesper-client-shell/src/settings/palette_tokens.rs`.

The input test uses GPUI's simulated keyboard and private test clipboard.
It does not exercise a native input method, drag-and-drop or VoiceOver.
Authenticated streaming, approvals, animated personas, tool activity
and inline WebViews are still unimplemented.
