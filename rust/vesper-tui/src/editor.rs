//! External `$EDITOR` escape hatch (`Ctrl-G`) and best-effort browser URL opener.

use std::env;
use std::fs;
use std::io;
use std::process::Command;

use tempfile::Builder;

/// Writes `initial` to a temporary `.md` file, opens `$VISUAL` / `$EDITOR` (falling back to
/// `nvim` / `vi`), and returns the edited contents once the editor exits.
pub fn edit_in_external_editor(initial: &str) -> io::Result<String> {
    let file = Builder::new()
        .prefix("vesper-draft-")
        .suffix(".md")
        .tempfile()?;
    fs::write(file.path(), initial)?;

    let editor = env::var("VISUAL")
        .or_else(|_| env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".to_string());
    let mut parts = editor.split_whitespace();
    let bin = parts.next().unwrap_or("vi");
    let mut cmd = Command::new(bin);
    for arg in parts {
        cmd.arg(arg);
    }
    cmd.arg(file.path());

    let status = cmd.status()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "editor {bin} exited with status {status}"
        )));
    }
    fs::read_to_string(file.path())
}

/// Best-effort open of a browser URL (`open` on macOS, `xdg-open` on Linux).
/// Silently ignores failures (e.g., headless SSH sessions) so the printed link always works.
pub fn try_open_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = Command::new("open").arg(url).spawn();

    #[cfg(target_os = "linux")]
    let _ = Command::new("xdg-open").arg(url).spawn();
}
