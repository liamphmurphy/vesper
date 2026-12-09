//! Command `vesper-mac` is `mac` in a run's Linux VM: it mirrors the git
//! checkout into the run's macOS guest VM, runs a command in the matching
//! relative directory there, and optionally captures screenshots or pulls
//! build artifacts back (ported from `server/cmd/vesper-mac/main.go`).

mod client;

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use tokio::process::Command;
use vesper_guest_proto::{MacExecReq, clean_mac_path};

use crate::client::{Client, INTERNAL_MAC_HOST, list_files, rel_dir};

const WORKSPACE_ROOT: &str = "/workspace";

const USAGE: &str = "\
usage: mac [-e KEY=VALUE]... [--pull PATH]... [--screenshot PATH] [--no-sync] [--] COMMAND [ARG...]
       mac --screenshot PATH
       mac --agent-log

Runs COMMAND in this run's macOS VM, in the directory matching the current
one. Before it runs, the git checkout you're in is mirrored there (tracked
files plus untracked ones git doesn't ignore; only what changed is sent).
Ignored files (build output, .build, DerivedData) stay on each side.

The first call in a run boots macOS, which can take a minute; later calls
reuse it. The macOS VM has no network access.

  -e KEY=VALUE   set an environment variable for COMMAND (repeatable)
  --pull PATH    after COMMAND, copy PATH (relative to the current directory)
                 back from the macOS VM (repeatable; even if COMMAND fails)
  --screenshot PATH
                 after COMMAND (or on its own), save a PNG of the macOS VM's
                 display to PATH (relative to the current directory) here, to
                 look at an app you changed. Open the app first: a window
                 started with open(1) stays up between calls.
  --no-sync      skip mirroring the checkout
  --agent-log    print the end of the macOS VM's guest agent log and its newest
                 kernel panic report, then exit, to see why mac itself is
                 failing (booting the VM if needed)

Examples:
  mac make -C macos mac-test
  mac swift test --package-path macos
  mac --pull macos/.build/test-results.xml xcodebuild test ...
  mac open build/MyApp.app && sleep 3 && mac --no-sync --screenshot shot.png
";

const SCREENSHOT_SCRIPT: &str = include_str!("../screenshot.sh");

#[derive(Default)]
struct ParsedArgs {
    envs: Vec<String>,
    pulls: Vec<String>,
    no_sync: bool,
    agent_log: bool,
    screenshot: String,
    argv: Vec<String>,
}

enum ParseOutcome {
    Help,
    Parsed(ParsedArgs),
    Error(String),
}

fn parse_args(args: &[String]) -> ParseOutcome {
    let mut parsed = ParsedArgs::default();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            parsed.argv.extend(args[i + 1..].iter().cloned());
            break;
        }
        if !arg.starts_with('-') || arg == "-" {
            parsed.argv.extend(args[i..].iter().cloned());
            break;
        }
        let stripped = arg.strip_prefix("--").unwrap_or_else(|| &arg[1..]);
        let (flag, inline_val) = match stripped.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (stripped, None),
        };
        match flag {
            "h" | "help" => return ParseOutcome::Help,
            "no-sync" => match parse_bool_val(flag, inline_val) {
                Ok(v) => parsed.no_sync = v,
                Err(e) => return ParseOutcome::Error(e),
            },
            "agent-log" => match parse_bool_val(flag, inline_val) {
                Ok(v) => parsed.agent_log = v,
                Err(e) => return ParseOutcome::Error(e),
            },
            "e" => match take_value(arg, inline_val, args, &mut i) {
                Ok(v) => parsed.envs.push(v),
                Err(e) => return ParseOutcome::Error(e),
            },
            "pull" => match take_value(arg, inline_val, args, &mut i) {
                Ok(v) => parsed.pulls.push(v),
                Err(e) => return ParseOutcome::Error(e),
            },
            "screenshot" => match take_value(arg, inline_val, args, &mut i) {
                Ok(v) => parsed.screenshot = v,
                Err(e) => return ParseOutcome::Error(e),
            },
            _ => return ParseOutcome::Error(format!("flag provided but not defined: -{flag}")),
        }
        i += 1;
    }
    ParseOutcome::Parsed(parsed)
}

fn parse_bool_val(flag: &str, inline: Option<&str>) -> std::result::Result<bool, String> {
    match inline {
        None => Ok(true),
        Some("1" | "t" | "T" | "true" | "TRUE" | "True") => Ok(true),
        Some("0" | "f" | "F" | "false" | "FALSE" | "False") => Ok(false),
        Some(v) => Err(format!("invalid boolean value {v:?} for -{flag}")),
    }
}

fn take_value(
    raw_flag: &str,
    inline: Option<&str>,
    args: &[String],
    idx: &mut usize,
) -> std::result::Result<String, String> {
    if let Some(v) = inline {
        return Ok(v.to_owned());
    }
    if *idx + 1 >= args.len() {
        return Err(format!("flag needs an argument: {raw_flag}"));
    }
    *idx += 1;
    Ok(args[*idx].clone())
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut stdout = io::stdout();
    let mut stderr = io::stderr();
    let code = run(&args, &mut stdout, &mut stderr).await;
    ExitCode::from(u8::try_from(code.clamp(0, 255)).unwrap_or(1))
}

async fn run<O: Write, E: Write>(args: &[String], stdout: &mut O, stderr: &mut E) -> i32 {
    let parsed = match parse_args(args) {
        ParseOutcome::Help => {
            let _ = stderr.write_all(USAGE.as_bytes());
            return 0;
        }
        ParseOutcome::Error(msg) => {
            let _ = writeln!(stderr, "{msg}");
            let _ = stderr.write_all(USAGE.as_bytes());
            return 2;
        }
        ParseOutcome::Parsed(p) => p,
    };

    if parsed.agent_log {
        if !parsed.argv.is_empty()
            || !parsed.envs.is_empty()
            || !parsed.pulls.is_empty()
            || parsed.no_sync
            || !parsed.screenshot.is_empty()
        {
            let _ = writeln!(stderr, "mac: --agent-log takes no command or other flags");
            return 2;
        }
        let client = Client::new(format!("http://{INTERNAL_MAC_HOST}"));
        match client.agent_log().await {
            Ok(log) => {
                let _ = stdout.write_all(log.as_bytes());
                return 0;
            }
            Err(e) => {
                let _ = writeln!(stderr, "mac: {e}");
                return 1;
            }
        }
    }

    if parsed.argv.is_empty() && parsed.screenshot.is_empty() {
        let _ = stderr.write_all(USAGE.as_bytes());
        return 2;
    }
    if parsed.argv.is_empty() && (!parsed.envs.is_empty() || !parsed.pulls.is_empty()) {
        let _ = writeln!(stderr, "mac: -e and --pull need a COMMAND");
        return 2;
    }
    if !parsed.screenshot.is_empty()
        && !Path::new(&parsed.screenshot)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
    {
        let _ = writeln!(
            stderr,
            "mac: --screenshot {}: the capture is a PNG, so name it .png",
            parsed.screenshot
        );
        return 2;
    }

    let mut env = BTreeMap::new();
    for kv in &parsed.envs {
        let Some((k, v)) = kv.split_once('=') else {
            let _ = writeln!(stderr, "mac: -e wants KEY=VALUE, got {kv:?}");
            return 2;
        };
        if k.is_empty() {
            let _ = writeln!(stderr, "mac: -e wants KEY=VALUE, got {kv:?}");
            return 2;
        }
        env.insert(k.to_owned(), v.to_owned());
    }

    let cwd = match std::env::current_dir() {
        Ok(d) => match std::fs::canonicalize(&d) {
            Ok(c) => c,
            Err(e) => {
                let _ = writeln!(stderr, "mac: {e}");
                return 1;
            }
        },
        Err(e) => {
            let _ = writeln!(stderr, "mac: {e}");
            return 1;
        }
    };
    let workspace = Path::new(WORKSPACE_ROOT);
    let rel_cwd = match rel_dir(workspace, &cwd) {
        Ok(r) => r,
        Err(e) => {
            let _ = writeln!(
                stderr,
                "mac: run mac from inside the workspace ({WORKSPACE_ROOT}): {e}"
            );
            return 2;
        }
    };

    let mut pull_paths = Vec::with_capacity(parsed.pulls.len());
    for p in &parsed.pulls {
        let joined = join_slash(&rel_cwd, p);
        match clean_mac_path(&joined, false) {
            Ok(rel) => pull_paths.push(rel),
            Err(e) => {
                let _ = writeln!(stderr, "mac: --pull {p}: {e}");
                return 2;
            }
        }
    }

    let shot_path = if !parsed.screenshot.is_empty() {
        let joined = join_slash(&rel_cwd, &parsed.screenshot);
        match clean_mac_path(&joined, false) {
            Ok(rel) => Some(rel),
            Err(e) => {
                let _ = writeln!(stderr, "mac: --screenshot {}: {e}", parsed.screenshot);
                return 2;
            }
        }
    } else {
        None
    };

    let client = Client::new(format!("http://{INTERNAL_MAC_HOST}"));
    if let Err(e) = client.start(Some(stderr)).await {
        let _ = writeln!(stderr, "mac: {e}");
        return 1;
    }

    if !parsed.no_sync && !parsed.argv.is_empty() {
        let top = match git_top_level(&cwd).await {
            Ok(t) => t,
            Err(e) => {
                let _ = writeln!(
                    stderr,
                    "mac: {e} (run mac inside a git checkout, or pass --no-sync)"
                );
                return 2;
            }
        };
        let manifest = match list_files(workspace, &top).await {
            Ok(m) => m,
            Err(e) => {
                let _ = writeln!(stderr, "mac: {e}");
                return 1;
            }
        };
        if let Err(e) = client.sync(workspace, &manifest).await {
            let _ = writeln!(stderr, "mac: sync to the macOS VM: {e}");
            return 1;
        }
    }

    let mut code = 0;
    if !parsed.argv.is_empty() {
        let req = MacExecReq {
            argv: parsed.argv,
            dir: rel_cwd,
            env,
        };
        match client.exec(&req, stdout, stderr).await {
            Ok(c) => code = c,
            Err((c, err)) => {
                let _ = writeln!(stderr, "mac: {err}");
                code = if c <= 0 { 1 } else { c };
            }
        }
    }

    if let Some(shot) = &shot_path
        && let Err(e) =
            capture_display(&client, workspace, shot, &parsed.screenshot, stdout, stderr).await
    {
        let _ = writeln!(stderr, "mac: --screenshot: {e}");
        if code == 0 {
            code = 1;
        }
    }

    if !pull_paths.is_empty()
        && let Err(e) = client.pull(workspace, &pull_paths, stderr).await
    {
        let _ = writeln!(stderr, "mac: --pull: {e}");
        if code == 0 {
            code = 1;
        }
    }

    code
}

async fn capture_display<O: Write, E: Write>(
    client: &Client,
    workspace: &Path,
    shot_path: &str,
    name: &str,
    stdout: &mut O,
    stderr: &mut E,
) -> client::Result<()> {
    let mut size_buf = Vec::new();
    let mut log_buf = Vec::new();
    let req = MacExecReq {
        argv: vec![
            "/bin/sh".into(),
            "-c".into(),
            SCREENSHOT_SCRIPT.into(),
            "sh".into(),
            shot_path.into(),
        ],
        ..Default::default()
    };
    let code = match client.exec(&req, &mut size_buf, &mut log_buf).await {
        Ok(c) => c,
        Err((_c, err)) => return Err(err),
    };
    if code != 0 {
        return Err(client::MacClientError::Message(format!(
            "the capture in the macOS VM exited {code}: {}",
            String::from_utf8_lossy(&log_buf).trim()
        )));
    }
    client
        .pull(workspace, &[shot_path.to_owned()], stderr)
        .await?;
    let size = String::from_utf8_lossy(&size_buf).trim().to_owned();
    let _ = writeln!(stdout, "{name} ({size})");
    Ok(())
}

async fn git_top_level(dir: &Path) -> std::result::Result<PathBuf, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .await
        .map_err(|_| format!("{} isn't in a git checkout", dir.display()))?;
    if !out.status.success() {
        return Err(format!("{} isn't in a git checkout", dir.display()));
    }
    let top = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let path = PathBuf::from(&top);
    Ok(std::fs::canonicalize(&path).unwrap_or(path))
}

fn join_slash(prefix: &str, tail: &str) -> String {
    if prefix.is_empty() {
        tail.replace('\\', "/")
    } else {
        format!("{prefix}/{}", tail.replace('\\', "/"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn usage_errors_exit_before_reaching_the_vm() {
        let cases: &[(&str, &[&str], i32, &str)] = &[
            ("no command", &[], 2, "usage: mac"),
            ("help", &["-h"], 0, "usage: mac"),
            (
                "bad env",
                &["-e", "NOEQUALS", "swift", "build"],
                2,
                "-e wants KEY=VALUE",
            ),
            (
                "agent log with a command",
                &["--agent-log", "swift", "build"],
                2,
                "--agent-log takes no command",
            ),
            (
                "agent log with a screenshot",
                &["--agent-log", "--screenshot", "a.png"],
                2,
                "--agent-log takes no command",
            ),
            (
                "screenshot that isn't a png",
                &["--screenshot", "shot.jpg"],
                2,
                "name it .png",
            ),
            (
                "pull without a command",
                &["--screenshot", "a.png", "--pull", "out.xml"],
                2,
                "need a COMMAND",
            ),
        ];

        for (name, args, want_code, want_stderr) in cases {
            let owned: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
            let mut out = Vec::new();
            let mut err = Vec::new();
            let code = run(&owned, &mut out, &mut err).await;
            let err_str = String::from_utf8(err).unwrap();
            assert_eq!(code, *want_code, "{name}: stderr={err_str:?}");
            assert!(
                err_str.contains(want_stderr),
                "{name}: stderr {err_str:?} lacks {want_stderr:?}"
            );
        }
    }
}
