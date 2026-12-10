//! Command `vesper-screenshot` is `screenshot` in a run's Linux VM: it renders
//! a web page in headless Chromium and saves it as a PNG (ported from
//! `server/cmd/vesper-screenshot/main.go`).

use std::fs;
use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::time::Duration;

use tokio::process::Command;
use url::Url;

const USAGE: &str = "\
usage: screenshot [-o FILE] [--size WxH] [--wait MS] [--dark] URL

Saves a PNG of a web page as headless Chromium renders it, to look at a UI
you changed. URL is anything this VM can reach (http://localhost:3000/login)
or an HTML file on disk. Open the PNG with your file-reading tool.

  -o FILE      where to write the PNG (default screenshot.png)
  --size WxH   viewport in CSS pixels (default 1280x800). The capture is the
               viewport, so pass a tall height for a long page.
  --wait MS    how long the page's timers and animations may run before the
               capture (default 2000). Loading is always waited for.
  --dark       render with prefers-color-scheme: dark

Examples:
  screenshot http://localhost:3000/settings
  screenshot --size 390x844 -o mobile.png http://localhost:3000/
  screenshot --dark -o after.png dist/index.html
";

/// Matches `PLAYWRIGHT_VERSION` in `deploy/agent-base/Dockerfile`.
const PLAYWRIGHT_VERSION: &str = "1.65.2";

/// Where the VM image keeps the Chromium it ships for `screenshot`.
const IMAGE_BROWSER_DIR: &str = "/opt/vesper/browsers";

/// Bounds one capture so a page that never settles cannot hang a turn.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(90);

const BROWSER_NAMES: &[&str] = &[
    "chrome-headless-shell",
    "chromium",
    "chromium-browser",
    "google-chrome",
    "google-chrome-stable",
];

type GetEnvFn = Box<dyn Fn(&str) -> String + Send + Sync>;
type LookPathFn = Box<dyn Fn(&str) -> Option<PathBuf> + Send + Sync>;
type InstallFn = Box<dyn Fn(&Path, &mut dyn Write) -> Result<(), String> + Send + Sync>;

struct Env {
    getenv: GetEnvFn,
    look_path: LookPathFn,
    home_dir: PathBuf,
    image_dir: PathBuf,
    install: InstallFn,
}

impl Env {
    fn system() -> Self {
        let home_dir = std::env::var_os("HOME").map_or_else(PathBuf::new, PathBuf::from);
        Self {
            getenv: Box::new(|k| std::env::var(k).unwrap_or_default()),
            look_path: Box::new(look_path_system),
            home_dir,
            image_dir: PathBuf::from(IMAGE_BROWSER_DIR),
            install: Box::new(install_chromium),
        }
    }
}

fn look_path_system(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

struct ParsedArgs {
    out: String,
    size: String,
    wait: i32,
    dark: bool,
    positional: Vec<String>,
}

enum ParseOutcome {
    Help,
    Parsed(ParsedArgs),
    Error(String),
}

fn parse_args(args: &[String]) -> ParseOutcome {
    let mut parsed = ParsedArgs {
        out: "screenshot.png".to_owned(),
        size: "1280x800".to_owned(),
        wait: 2000,
        dark: false,
        positional: Vec::new(),
    };
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            parsed.positional.extend(args[i + 1..].iter().cloned());
            break;
        }
        if !arg.starts_with('-') || arg == "-" {
            parsed.positional.extend(args[i..].iter().cloned());
            break;
        }
        let stripped = arg.strip_prefix("--").unwrap_or_else(|| &arg[1..]);
        let (flag, inline) = match stripped.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (stripped, None),
        };
        match flag {
            "h" | "help" => return ParseOutcome::Help,
            "dark" => match parse_bool_val(flag, inline) {
                Ok(v) => parsed.dark = v,
                Err(e) => return ParseOutcome::Error(e),
            },
            "o" => match take_value(arg, inline, args, &mut i) {
                Ok(v) => parsed.out = v,
                Err(e) => return ParseOutcome::Error(e),
            },
            "size" => match take_value(arg, inline, args, &mut i) {
                Ok(v) => parsed.size = v,
                Err(e) => return ParseOutcome::Error(e),
            },
            "wait" => match take_value(arg, inline, args, &mut i) {
                Ok(v) => match v.parse::<i32>() {
                    Ok(n) => parsed.wait = n,
                    Err(_) => {
                        return ParseOutcome::Error(format!(
                            "invalid value {v:?} for flag -wait: parse error"
                        ));
                    }
                },
                Err(e) => return ParseOutcome::Error(e),
            },
            _ => return ParseOutcome::Error(format!("flag provided but not defined: -{flag}")),
        }
        i += 1;
    }
    ParseOutcome::Parsed(parsed)
}

fn parse_bool_val(flag: &str, inline: Option<&str>) -> Result<bool, String> {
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
) -> Result<String, String> {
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
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut stdout = io::stdout();
    let mut stderr = io::stderr();
    let code = run(&args, &mut stdout, &mut stderr, &Env::system()).await;
    ExitCode::from(u8::try_from(code.clamp(0, 255)).unwrap_or(1))
}

async fn run<O: Write, E: Write>(
    args: &[String],
    stdout: &mut O,
    stderr: &mut E,
    env: &Env,
) -> i32 {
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

    if parsed.positional.len() != 1 {
        let _ = stderr.write_all(USAGE.as_bytes());
        return 2;
    }
    let (width, height) = match parse_size(&parsed.size) {
        Ok(dims) => dims,
        Err(e) => {
            let _ = writeln!(stderr, "screenshot: --size {}: {e}", parsed.size);
            return 2;
        }
    };
    if parsed.wait < 0 || parsed.wait > 60_000 {
        let _ = writeln!(
            stderr,
            "screenshot: --wait {}: want 0 to 60000 milliseconds",
            parsed.wait
        );
        return 2;
    }
    let target = match page_url(&parsed.positional[0]) {
        Ok(u) => u,
        Err(e) => {
            let _ = writeln!(stderr, "screenshot: {e}");
            return 2;
        }
    };
    let out_path = match abs_path(Path::new(&parsed.out)) {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(stderr, "screenshot: -o {}: {e}", parsed.out);
            return 2;
        }
    };

    if let Err(e) = check_reachable(&target, stderr).await {
        let _ = writeln!(stderr, "screenshot: {e}");
        return 1;
    }
    let browser = match find_or_install_browser(env, stderr) {
        Ok(b) => b,
        Err(e) => {
            let _ = writeln!(stderr, "screenshot: {e}");
            return 1;
        }
    };
    if let Some(parent) = out_path.parent()
        && let Err(e) = fs::create_dir_all(parent)
    {
        let _ = writeln!(stderr, "screenshot: {e}");
        return 1;
    }
    // A stale file from an earlier capture must not pass for this one.
    if let Err(e) = fs::remove_file(&out_path)
        && e.kind() != io::ErrorKind::NotFound
    {
        let _ = writeln!(stderr, "screenshot: {e}");
        return 1;
    }

    let opts = CaptureOpts {
        url: target,
        out: out_path,
        width,
        height,
        wait_ms: parsed.wait,
        dark: parsed.dark,
    };
    if let Err(e) = capture(&browser, &opts).await {
        let _ = writeln!(stderr, "screenshot: {e}");
        return 1;
    }
    let _ = writeln!(stdout, "{} ({width}x{height})", parsed.out);
    0
}

fn abs_path(path: &Path) -> io::Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn parse_size(s: &str) -> Result<(u32, u32), String> {
    let trimmed = s.trim().to_ascii_lowercase();
    let Some((w, h)) = trimmed.split_once('x') else {
        return Err("want WIDTHxHEIGHT, like 1280x800".to_owned());
    };
    let width = w
        .parse::<u32>()
        .map_err(|_| "want WIDTHxHEIGHT, like 1280x800".to_owned())?;
    let height = h
        .parse::<u32>()
        .map_err(|_| "want WIDTHxHEIGHT, like 1280x800".to_owned())?;
    if !(16..=8192).contains(&width) || !(16..=16384).contains(&height) {
        return Err("want a width of 16 to 8192 and a height of 16 to 16384".to_owned());
    }
    Ok((width, height))
}

fn page_url(arg: &str) -> Result<String, String> {
    let arg = arg.trim();
    if arg.is_empty() {
        return Err("give a URL or an HTML file".to_owned());
    }
    if let Ok(parsed) = Url::parse(arg) {
        match parsed.scheme() {
            "http" | "https" => {
                if parsed.host_str().is_none_or(str::is_empty) {
                    return Err(format!("{arg} has no host"));
                }
                return Ok(arg.to_owned());
            }
            "file" => return Ok(arg.to_owned()),
            _ => {}
        }
    }
    if fs::metadata(arg).is_ok() {
        let abs = abs_path(Path::new(arg)).map_err(|e| e.to_string())?;
        let url = Url::from_file_path(&abs)
            .map_err(|()| format!("cannot convert {} to file URL", abs.display()))?;
        return Ok(url.to_string());
    }
    if arg.contains("://") {
        return Err(format!(
            "{arg}: only http, https and file URLs can be captured"
        ));
    }
    let host = arg.split('/').next().unwrap_or("");
    if host == "localhost" || host.contains(':') {
        return Ok(format!("http://{arg}"));
    }
    Err(format!("{arg} is neither a URL nor a file here"))
}

async fn check_reachable<W: Write>(target: &str, status: &mut W) -> Result<(), String> {
    if !target.starts_with("http://") && !target.starts_with("https://") {
        return Ok(());
    }
    let parsed = Url::parse(target).map_err(|e| e.to_string())?;
    let host = parsed.host_str().unwrap_or_default().to_owned();
    let port = parsed.port_or_known_default().unwrap_or(80);
    let is_localhost = host == "localhost" || host.ends_with(".localhost");

    let send_once = |override_ip: Option<IpAddr>| {
        let host = host.clone();
        let target = target.to_owned();
        async move {
            let mut builder = reqwest::Client::builder().timeout(Duration::from_secs(15));
            if let Some(ip) = override_ip {
                builder = builder.resolve(&host, SocketAddr::new(ip, port));
            }
            let client = builder.build().map_err(|e| e.to_string())?;
            client.get(&target).send().await.map_err(|e| e.to_string())
        }
    };

    let resp = if is_localhost {
        match send_once(Some(IpAddr::V4(Ipv4Addr::LOCALHOST))).await {
            Ok(r) => r,
            Err(_) => send_once(Some(IpAddr::V6(Ipv6Addr::LOCALHOST)))
                .await
                .map_err(|e| {
                    format!("nothing answers at {target} ({e}); start the server first")
                })?,
        }
    } else {
        send_once(None)
            .await
            .map_err(|e| format!("nothing answers at {target} ({e}); start the server first"))?
    };

    if resp.status().as_u16() >= 400 {
        let reason = resp.status().canonical_reason().unwrap_or("");
        let code = resp.status().as_u16();
        let status_text = if reason.is_empty() {
            code.to_string()
        } else {
            format!("{code} {reason}")
        };
        let _ = writeln!(
            status,
            "screenshot: {target} answered {status_text}; capturing that page"
        );
    }
    Ok(())
}

fn find_or_install_browser(env: &Env, status: &mut dyn Write) -> Result<PathBuf, String> {
    let explicit = (env.getenv)("VESPER_SCREENSHOT_BROWSER");
    let explicit = explicit.trim();
    if !explicit.is_empty() {
        let path = PathBuf::from(explicit);
        if !is_executable(&path) {
            return Err(format!(
                "VESPER_SCREENSHOT_BROWSER={explicit} isn't an executable file"
            ));
        }
        return Ok(path);
    }

    let user_dir = env.home_dir.join(".cache").join("vesper-screenshot");
    let primary_dirs = [env.image_dir.clone(), user_dir.clone()];
    if let Some(p) = playwright_browser(&primary_dirs) {
        return Ok(p);
    }

    for name in BROWSER_NAMES {
        if let Some(p) = (env.look_path)(name) {
            return Ok(p);
        }
    }

    let mut fallback_dirs = Vec::new();
    let pw_env = (env.getenv)("PLAYWRIGHT_BROWSERS_PATH");
    if !pw_env.trim().is_empty() {
        fallback_dirs.push(PathBuf::from(pw_env.trim()));
    }
    fallback_dirs.push(env.home_dir.join(".cache").join("ms-playwright"));
    if let Some(p) = playwright_browser(&fallback_dirs) {
        return Ok(p);
    }

    let _ = writeln!(
        status,
        "screenshot: no Chromium in this VM yet; downloading it once (about 300 MB)"
    );
    (env.install)(&user_dir, status).map_err(|e| format!("download Chromium: {e}"))?;
    if let Some(p) = playwright_browser(std::slice::from_ref(&user_dir)) {
        return Ok(p);
    }
    Err(format!(
        "Chromium was downloaded to {} but no browser binary is there",
        user_dir.display()
    ))
}

/// Finds the newest Chromium in Playwright-layout browser directories,
/// preferring the smaller headless shell over full Chromium.
fn playwright_browser(dirs: &[PathBuf]) -> Option<PathBuf> {
    let patterns: &[(&str, &str, &str)] = &[
        (
            "chromium_headless_shell-",
            "chrome-headless-shell-",
            "chrome-headless-shell",
        ),
        ("chromium_headless_shell-", "chrome-linux", "headless_shell"),
        ("chromium-", "chrome-linux", "chrome"),
    ];
    for dir in dirs {
        for (top_prefix, sub_prefix, bin_name) in patterns {
            let mut matches = Vec::new();
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            for top in entries.flatten() {
                let top_name = top.file_name();
                let Some(top_str) = top_name.to_str() else {
                    continue;
                };
                if !top_str.starts_with(top_prefix) {
                    continue;
                }
                let Ok(sub_entries) = fs::read_dir(top.path()) else {
                    continue;
                };
                for sub in sub_entries.flatten() {
                    let sub_name = sub.file_name();
                    let Some(sub_str) = sub_name.to_str() else {
                        continue;
                    };
                    if !sub_str.starts_with(sub_prefix) {
                        continue;
                    }
                    let candidate = sub.path().join(bin_name);
                    if is_executable(&candidate) {
                        let rev = revision(top_str);
                        matches.push((rev, candidate));
                    }
                }
            }
            matches.sort_by_key(|a| std::cmp::Reverse(a.0));
            if let Some((_, best)) = matches.into_iter().next() {
                return Some(best);
            }
        }
    }
    None
}

fn revision(dir_name: &str) -> u64 {
    dir_name
        .split_once('-')
        .and_then(|(_, n)| n.parse::<u64>().ok())
        .unwrap_or(0)
}

fn is_executable(path: &Path) -> bool {
    fs::metadata(path)
        .is_ok_and(|st| st.file_type().is_file() && (st.permissions().mode() & 0o111) != 0)
}

fn install_chromium(dir: &Path, status: &mut dyn Write) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let pkg = format!("playwright@{PLAYWRIGHT_VERSION}");
    let out = std::process::Command::new("npx")
        .args(["--yes", &pkg, "install", "chromium-headless-shell"])
        .env("PLAYWRIGHT_BROWSERS_PATH", dir)
        .output()
        .map_err(|e| e.to_string())?;
    let _ = status.write_all(&out.stdout);
    let _ = status.write_all(&out.stderr);
    if !out.status.success() {
        return Err(format!("npx exited with {}", out.status));
    }
    Ok(())
}

struct CaptureOpts {
    url: String,
    out: PathBuf,
    width: u32,
    height: u32,
    wait_ms: i32,
    dark: bool,
}

fn browser_args(opts: &CaptureOpts, profile_dir: &Path) -> Vec<String> {
    let mut args = vec![
        "--headless".to_owned(),
        format!("--screenshot={}", opts.out.display()),
        format!("--window-size={},{}", opts.width, opts.height),
        "--hide-scrollbars".to_owned(),
        "--no-first-run".to_owned(),
        "--disable-gpu".to_owned(),
        format!("--user-data-dir={}", profile_dir.display()),
        format!("--virtual-time-budget={}", opts.wait_ms),
    ];
    if opts.dark {
        args.push("--blink-settings=preferredColorScheme=0".to_owned());
    }
    args.push(opts.url.clone());
    args
}

async fn capture(browser: &Path, opts: &CaptureOpts) -> Result<(), String> {
    let profile = tempfile::Builder::new()
        .prefix("vesper-screenshot-")
        .tempdir()
        .map_err(|e| e.to_string())?;
    let args = browser_args(opts, profile.path());
    let child = Command::new(browser)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Chromium failed on {} ({e})", opts.url))?;

    let waited = tokio::time::timeout(CAPTURE_TIMEOUT, child.wait_with_output()).await;
    let output = match waited {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return Err(format!("Chromium failed on {} ({e})", opts.url)),
        Err(_) => {
            return Err(format!(
                "{} didn't finish rendering within {}s",
                opts.url,
                CAPTURE_TIMEOUT.as_secs()
            ));
        }
    };

    let has_nonempty_file = fs::metadata(&opts.out).is_ok_and(|st| st.len() > 0);
    if !has_nonempty_file {
        let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
        combined.push_str(&String::from_utf8_lossy(&output.stderr));
        let detail = last_lines(&combined, 6);
        if !output.status.success() {
            return Err(format!(
                "Chromium failed on {} ({})\n{detail}",
                opts.url, output.status
            ));
        }
        return Err(format!(
            "Chromium wrote no image for {}; is the page reachable?\n{detail}",
            opts.url
        ));
    }
    Ok(())
}

fn last_lines(s: &str, n: usize) -> String {
    let trimmed = s.trim_end_matches('\n');
    let lines: Vec<&str> = trimmed.split('\n').collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].join("\n")
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    const FAKE_BROWSER: &str = "\
#!/bin/sh
printf '%s\\n' \"$@\" > \"$0.args\"
for a in \"$@\"; do
  case \"$a\" in
    --screenshot=*) out=\"${a#--screenshot=}\" ;;
    *blank*) blank=1 ;;
  esac
done
[ -n \"${blank:-}\" ] || printf 'PNG' > \"$out\"
";

    fn write_browser(path: &Path) -> PathBuf {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, FAKE_BROWSER).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        path.to_path_buf()
    }

    fn test_env(home: &Path, image: &Path) -> Env {
        Env {
            getenv: Box::new(|_| String::new()),
            look_path: Box::new(|_| None),
            home_dir: home.to_path_buf(),
            image_dir: image.to_path_buf(),
            install: Box::new(|_, _| {
                panic!("the browser was downloaded although one was available");
            }),
        }
    }

    async fn spawn_page_server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first = req.lines().next().unwrap_or("");
                    let resp = if first.contains("/missing") {
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found"
                    } else {
                        "HTTP/1.1 200 OK\r\nContent-Length: 13\r\nConnection: close\r\n\r\n<html></html>"
                    };
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn capture_runs_browser_with_requested_viewport() {
        let home = tempfile::tempdir().unwrap();
        let image = tempfile::tempdir().unwrap();
        let bin_dir = tempfile::tempdir().unwrap();
        let out_dir = tempfile::tempdir().unwrap();
        let browser = write_browser(&bin_dir.path().join("chromium"));
        let browser_str = browser.to_string_lossy().into_owned();
        let mut env = test_env(home.path(), image.path());
        env.getenv = Box::new(move |k| {
            if k == "VESPER_SCREENSHOT_BROWSER" {
                browser_str.clone()
            } else {
                String::new()
            }
        });

        let out = out_dir.path().join("shots/after.png");
        let url = format!("{}/settings", spawn_page_server().await);
        let args = vec![
            "--size".into(),
            "390x844".into(),
            "--wait".into(),
            "500".into(),
            "--dark".into(),
            "-o".into(),
            out.to_string_lossy().into_owned(),
            url.clone(),
        ];
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run(&args, &mut stdout, &mut stderr, &env).await;
        assert_eq!(code, 0, "stderr={}", String::from_utf8_lossy(&stderr));
        assert!(out.exists());
        assert!(String::from_utf8(stdout).unwrap().contains("390x844"));

        let raw = fs::read_to_string(format!("{}.args", browser.display())).unwrap();
        let recorded: Vec<&str> = raw.trim().lines().collect();
        for want in [
            "--headless".to_owned(),
            format!("--screenshot={}", out.display()),
            "--window-size=390,844".to_owned(),
            "--virtual-time-budget=500".to_owned(),
            "--blink-settings=preferredColorScheme=0".to_owned(),
        ] {
            assert!(
                recorded.contains(&want.as_str()),
                "browser args {recorded:?} lack {want:?}"
            );
        }
        assert_eq!(recorded.last().copied(), Some(url.as_str()));
    }

    #[test]
    fn light_capture_does_not_force_color_scheme() {
        let args = browser_args(
            &CaptureOpts {
                url: "http://x/".into(),
                out: PathBuf::from("/tmp/o.png"),
                width: 1280,
                height: 800,
                wait_ms: 2000,
                dark: false,
            },
            Path::new("/tmp/p"),
        );
        assert!(
            args.iter().all(|a| !a.contains("preferredColorScheme")),
            "plain capture forced a color scheme: {args:?}"
        );
    }

    #[test]
    fn browser_lookup_precedence() {
        let home = tempfile::tempdir().unwrap();
        let image = tempfile::tempdir().unwrap();
        let path_dir = tempfile::tempdir().unwrap();
        let project_cache = tempfile::tempdir().unwrap();

        let on_path = write_browser(&path_dir.path().join("chromium"));
        write_browser(&project_cache.path().join(
            "chromium_headless_shell-1200/chrome-headless-shell-linux-arm64/chrome-headless-shell",
        ));
        let newer = write_browser(&project_cache.path().join(
            "chromium_headless_shell-1255/chrome-headless-shell-linux-arm64/chrome-headless-shell",
        ));
        write_browser(
            &project_cache
                .path()
                .join("chromium-1300/chrome-linux/chrome"),
        );

        let cache_str = project_cache.path().to_string_lossy().into_owned();
        let mut env = test_env(home.path(), image.path());
        env.getenv = Box::new(move |k| {
            if k == "PLAYWRIGHT_BROWSERS_PATH" {
                cache_str.clone()
            } else {
                String::new()
            }
        });
        assert_eq!(
            find_or_install_browser(&env, &mut io::sink()).unwrap(),
            newer
        );

        let on_path_clone = on_path.clone();
        env.look_path = Box::new(move |name| {
            if name == "chromium" {
                Some(on_path_clone.clone())
            } else {
                None
            }
        });
        assert_eq!(
            find_or_install_browser(&env, &mut io::sink()).unwrap(),
            on_path
        );

        let own = write_browser(&home.path().join(
            ".cache/vesper-screenshot/chromium_headless_shell-1255/chrome-headless-shell-linux-arm64/chrome-headless-shell",
        ));
        assert_eq!(find_or_install_browser(&env, &mut io::sink()).unwrap(), own);

        let shipped = write_browser(&image.path().join(
            "chromium_headless_shell-1255/chrome-headless-shell-linux-arm64/chrome-headless-shell",
        ));
        assert_eq!(
            find_or_install_browser(&env, &mut io::sink()).unwrap(),
            shipped
        );
    }

    #[test]
    fn missing_browser_is_downloaded_once() {
        let home = tempfile::tempdir().unwrap();
        let image = tempfile::tempdir().unwrap();
        let installs = Arc::new(AtomicUsize::new(0));
        let installs_clone = Arc::clone(&installs);
        let mut env = test_env(home.path(), image.path());
        env.install = Box::new(move |dir, _| {
            installs_clone.fetch_add(1, Ordering::SeqCst);
            write_browser(&dir.join(
                "chromium_headless_shell-1255/chrome-headless-shell-linux-arm64/chrome-headless-shell",
            ));
            Ok(())
        });

        let mut status = Vec::new();
        let first = find_or_install_browser(&env, &mut status).unwrap();
        assert!(
            String::from_utf8(status)
                .unwrap()
                .contains("downloading it once")
        );
        let second = find_or_install_browser(&env, &mut io::sink()).unwrap();
        assert_eq!(second, first);
        assert_eq!(installs.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn failures_are_named_before_image_claimed() {
        let home = tempfile::tempdir().unwrap();
        let image = tempfile::tempdir().unwrap();
        let bin_dir = tempfile::tempdir().unwrap();
        let out_dir = tempfile::tempdir().unwrap();
        let browser = write_browser(&bin_dir.path().join("chromium"));
        let browser_str = browser.to_string_lossy().into_owned();
        let mut env = test_env(home.path(), image.path());
        env.getenv = Box::new(move |k| {
            if k == "VESPER_SCREENSHOT_BROWSER" {
                browser_str.clone()
            } else {
                String::new()
            }
        });

        let base = spawn_page_server().await;
        let closed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_url = format!("http://{}", closed_listener.local_addr().unwrap());
        drop(closed_listener);

        let stale = out_dir.path().join("stale.png");
        fs::write(&stale, "old capture").unwrap();
        let stale_str = stale.to_string_lossy().into_owned();
        let blank_url = format!("{base}/blank");

        let cases: Vec<(&str, Vec<String>, i32, &str)> = vec![
            ("no url", vec![], 2, "usage: screenshot"),
            ("help", vec!["-h".into()], 0, "usage: screenshot"),
            (
                "bad size",
                vec!["--size".into(), "wide".into(), base.clone()],
                2,
                "want WIDTHxHEIGHT",
            ),
            (
                "huge size",
                vec!["--size".into(), "99999x800".into(), base.clone()],
                2,
                "want a width of 16 to 8192",
            ),
            (
                "bad wait",
                vec!["--wait".into(), "-1".into(), base.clone()],
                2,
                "want 0 to 60000",
            ),
            (
                "other scheme",
                vec!["ftp://example.test/x".into()],
                2,
                "only http, https and file",
            ),
            (
                "neither url nor file",
                vec!["dist/index.html".into()],
                2,
                "neither a URL nor a file",
            ),
            (
                "server not running",
                vec![closed_url],
                1,
                "start the server first",
            ),
            (
                "browser wrote nothing",
                vec!["-o".into(), stale_str, blank_url],
                1,
                "wrote no image",
            ),
        ];

        for (name, args, want_code, want_stderr) in cases {
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            let code = run(&args, &mut stdout, &mut stderr, &env).await;
            let err_str = String::from_utf8(stderr).unwrap();
            assert_eq!(code, want_code, "{name}: stderr={err_str:?}");
            assert!(
                err_str.contains(want_stderr),
                "{name}: stderr {err_str:?} lacks {want_stderr:?}"
            );
            if want_code != 0 {
                assert!(stdout.is_empty(), "{name}: stdout not empty");
            }
        }
        assert!(
            !stale.exists(),
            "stale capture should be removed before failing"
        );
    }

    #[tokio::test]
    async fn error_pages_are_captured_with_warning() {
        let home = tempfile::tempdir().unwrap();
        let image = tempfile::tempdir().unwrap();
        let bin_dir = tempfile::tempdir().unwrap();
        let out_dir = tempfile::tempdir().unwrap();
        let browser = write_browser(&bin_dir.path().join("chromium"));
        let browser_str = browser.to_string_lossy().into_owned();
        let mut env = test_env(home.path(), image.path());
        env.getenv = Box::new(move |k| {
            if k == "VESPER_SCREENSHOT_BROWSER" {
                browser_str.clone()
            } else {
                String::new()
            }
        });

        let out = out_dir.path().join("404.png");
        let url = format!("{}/missing", spawn_page_server().await);
        let args = vec!["-o".into(), out.to_string_lossy().into_owned(), url];
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run(&args, &mut stdout, &mut stderr, &env).await;
        assert_eq!(code, 0, "stderr={}", String::from_utf8_lossy(&stderr));
        assert!(String::from_utf8(stderr).unwrap().contains("answered 404"));
    }

    #[test]
    fn test_page_url() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("index.html");
        fs::write(&file, "<html></html>").unwrap();
        let file_str = file.to_string_lossy().into_owned();
        let cases = [
            ("http://localhost:3000/a?b=1", "http://localhost:3000/a?b=1"),
            ("https://example.test/", "https://example.test/"),
            ("localhost:3000/login", "http://localhost:3000/login"),
            ("127.0.0.1:8080", "http://127.0.0.1:8080"),
            ("localhost", "http://localhost"),
        ];
        for (arg, want) in cases {
            assert_eq!(page_url(arg).unwrap(), want);
        }
        assert_eq!(page_url(&file_str).unwrap(), format!("file://{file_str}"));
    }

    #[test]
    fn playwright_version_matches_agent_base_image() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let dockerfile = manifest_dir.join("../../../deploy/agent-base/Dockerfile");
        let raw = fs::read_to_string(&dockerfile).unwrap();
        let version = raw
            .lines()
            .find_map(|l| l.strip_prefix("ARG PLAYWRIGHT_VERSION="))
            .map(str::trim)
            .expect("deploy/agent-base/Dockerfile missing ARG PLAYWRIGHT_VERSION");
        assert_eq!(version, PLAYWRIGHT_VERSION);
        assert!(raw.contains(IMAGE_BROWSER_DIR));
    }
}
