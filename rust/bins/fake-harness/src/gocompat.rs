//! The Go standard library behaviors the fake's output depends on: path
//! cleaning, `fmt.Sscan`, `time.ParseDuration`, RFC 3339 times, `os/exec`
//! and `os` error wording, `os.Getwd` and runtime panics.

use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// `os.Getenv`.
pub fn env(key: &str) -> String {
    std::env::var_os(key)
        .map(|v| crate::gojson::go_string(v.as_encoded_bytes()))
        .unwrap_or_default()
}

/// Writes `msg` and exits 2 like an unrecovered Go panic.
pub fn go_panic(msg: &str) -> ! {
    crate::out::write_stderr(
        format!("panic: {msg}\n\ngoroutine 1 [running]:\nmain.main()\n").as_bytes(),
    );
    std::process::exit(2)
}

/// `s[i]` on a slice, panicking like Go when out of range.
pub fn index<T: Clone>(s: &[T], i: usize) -> T {
    match s.get(i) {
        Some(v) => v.clone(),
        None => go_panic(&format!(
            "runtime error: index out of range [{i}] with length {}",
            s.len()
        )),
    }
}

// ---------------------------------------------------------------------------
// path/filepath (Unix).

/// `filepath.Clean`.
pub fn clean(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let rooted = p.starts_with('/');
    let mut out: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|l| *l != "..") {
                    out.pop();
                } else if !rooted {
                    out.push("..");
                }
            }
            p => out.push(p),
        }
    }
    let joined = out.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".into(),
        (false, false) => joined,
    }
}

/// `filepath.Join`.
pub fn join(parts: &[&str]) -> String {
    let nonempty: Vec<&str> = parts.iter().copied().filter(|p| !p.is_empty()).collect();
    if nonempty.is_empty() {
        return String::new();
    }
    clean(&nonempty.join("/"))
}

/// `filepath.Dir`.
pub fn dir(p: &str) -> String {
    let cut = p.rfind('/').map_or(0, |i| i + 1);
    clean(&p[..cut])
}

/// `filepath.Rel`, `None` where Go returns an error.
pub fn rel(base: &str, targ: &str) -> Option<String> {
    let base = clean(base);
    let targ = clean(targ);
    if targ == base {
        return Some(".".into());
    }
    let base = if base == "." { String::new() } else { base };
    if base.starts_with('/') != targ.starts_with('/') {
        return None;
    }
    let bparts: Vec<&str> = base.split('/').filter(|s| !s.is_empty()).collect();
    let tparts: Vec<&str> = targ.split('/').filter(|s| !s.is_empty()).collect();
    let common = bparts
        .iter()
        .zip(&tparts)
        .take_while(|(a, b)| a == b)
        .count();
    if bparts[common..].contains(&"..") {
        return None;
    }
    let mut out: Vec<&str> = vec![".."; bparts.len() - common];
    out.extend_from_slice(&tparts[common..]);
    Some(out.join("/"))
}

/// `os.Getwd`: `$PWD` when it names the working directory, else getcwd.
pub fn getwd() -> String {
    let dot = std::fs::metadata(".");
    if let Some(pwd) = std::env::var_os("PWD") {
        let pwd = crate::gojson::go_string(pwd.as_encoded_bytes());
        if pwd.starts_with('/')
            && let (Ok(a), Ok(b)) = (std::fs::metadata(&pwd), &dot)
            && a.dev() == b.dev()
            && a.ino() == b.ino()
        {
            return pwd;
        }
    }
    std::env::current_dir()
        .map(|p| crate::gojson::go_string(p.as_os_str().as_encoded_bytes()))
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// os.

/// The text Go gives an errno (`syscall.Errno.Error`).
pub fn errno_text(e: &io::Error) -> String {
    let Some(code) = e.raw_os_error() else {
        return e.to_string();
    };
    // SAFETY: strerror returns a pointer to a static, NUL-terminated message.
    let msg = unsafe { std::ffi::CStr::from_ptr(libc::strerror(code)) }
        .to_string_lossy()
        .into_owned();
    let mut c = msg.chars();
    match c.next() {
        Some(f) => f.to_lowercase().collect::<String>() + c.as_str(),
        None => format!("errno {code}"),
    }
}

/// A `*fs.PathError`'s text.
pub fn path_err(op: &str, path: &str, e: &io::Error) -> String {
    format!("{op} {path}: {}", errno_text(e))
}

/// `os.WriteFile(name, data, perm)`.
pub fn write_file(name: &str, data: &[u8], perm: u32) -> Result<(), String> {
    use std::io::Write as _;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(perm)
        .open(name)
        .map_err(|e| path_err("open", name, &e))?;
    f.write_all(data).map_err(|e| path_err("write", name, &e))
}

/// `os.MkdirAll(path, perm)`.
pub fn mkdir_all(path: &str, perm: u32) -> Result<(), String> {
    if let Ok(m) = std::fs::metadata(path) {
        if m.is_dir() {
            return Ok(());
        }
        return Err(path_err(
            "mkdir",
            path,
            &io::Error::from_raw_os_error(libc::ENOTDIR),
        ));
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(perm)
        .create(path)
        .map_err(|e| path_err("mkdir", path, &e))
}

/// `os.Stat(p)` succeeded.
pub fn exists(p: &str) -> bool {
    std::fs::metadata(p).is_ok()
}

/// `os.ReadFile`, with Go's string conversion; empty on error.
pub fn read_string(p: &str) -> String {
    std::fs::read(p)
        .map(|b| crate::gojson::go_string(&b))
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// os/exec.

/// The outcome of a command as Go's `error` prints it.
pub fn exec_err_text(status: &io::Result<ExitStatus>, name: &str) -> Option<String> {
    use std::os::unix::process::ExitStatusExt;
    match status {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(format!(
            "exec: \"{name}\": executable file not found in $PATH"
        )),
        Err(e) => Some(format!("fork/exec {name}: {}", errno_text(e))),
        Ok(s) if s.success() => None,
        Ok(s) => match (s.code(), s.signal()) {
            (Some(c), _) => Some(format!("exit status {c}")),
            (None, Some(sig)) => {
                let core = if s.core_dumped() {
                    " (core dumped)"
                } else {
                    ""
                };
                Some(format!("signal: {}{core}", signal_name(sig)))
            }
            _ => Some("exit status -1".into()),
        },
    }
}

fn signal_name(sig: i32) -> String {
    match sig {
        libc::SIGHUP => "hangup".into(),
        libc::SIGINT => "interrupt".into(),
        libc::SIGQUIT => "quit".into(),
        libc::SIGILL => "illegal instruction".into(),
        libc::SIGTRAP => "trace/breakpoint trap".into(),
        libc::SIGABRT => "aborted".into(),
        libc::SIGBUS => "bus error".into(),
        libc::SIGFPE => "floating point exception".into(),
        libc::SIGKILL => "killed".into(),
        libc::SIGUSR1 => "user defined signal 1".into(),
        libc::SIGSEGV => "segmentation fault".into(),
        libc::SIGUSR2 => "user defined signal 2".into(),
        libc::SIGPIPE => "broken pipe".into(),
        libc::SIGALRM => "alarm clock".into(),
        libc::SIGTERM => "terminated".into(),
        n => format!("signal {n}"),
    }
}

/// `exec.Command(name, args...).CombinedOutput()`: the output and the
/// error's text (`None` for nil).
pub fn combined_output(
    name: &str,
    args: &[&str],
    stdin: Option<&[u8]>,
) -> (Vec<u8>, Option<String>) {
    use std::io::{Read as _, Write as _};
    let (mut reader, writer) = match io::pipe() {
        Ok(p) => p,
        Err(e) => return (Vec::new(), Some(errno_text(&e))),
    };
    let writer2 = match writer.try_clone() {
        Ok(w) => w,
        Err(e) => return (Vec::new(), Some(errno_text(&e))),
    };
    let mut cmd = Command::new(name);
    cmd.args(args).stdout(writer).stderr(writer2);
    cmd.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return (Vec::new(), exec_err_text(&Err(e), name)),
    };
    // The pipe's write ends live on in the child only.
    drop(cmd);
    if let (Some(input), Some(mut sin)) = (stdin, child.stdin.take()) {
        let input = input.to_vec();
        std::thread::spawn(move || {
            let _ = sin.write_all(&input);
        });
    }
    let mut out = Vec::new();
    let _ = reader.read_to_end(&mut out);
    let status = child.wait();
    (out, exec_err_text(&status, name))
}

/// `exec.Command(name, args...).Run()` succeeded.
pub fn run(name: &str, args: &[&str]) -> bool {
    Command::new(name)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

// ---------------------------------------------------------------------------
// fmt and time.

/// `fmt.Sscan(s, &n)` into an integer: `None` leaves `n` unchanged.
pub fn sscan_int(s: &str) -> Option<i64> {
    let s = s.trim_start_matches(|c: char| c.is_whitespace());
    let (neg, s) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let (base, digits, s) = if let Some(rest) = s.strip_prefix('0') {
        match rest.as_bytes().first() {
            Some(b'b' | b'B') => (2, "01_", &rest[1..]),
            Some(b'o' | b'O') => (8, "01234567_", &rest[1..]),
            Some(b'x' | b'X') => (16, "0123456789aAbBcCdDeEfF_", &rest[1..]),
            _ => (8, "01234567_", s),
        }
    } else {
        (10, "0123456789_", s)
    };
    let tok: String = s.chars().take_while(|c| digits.contains(*c)).collect();
    let clean: String = tok.chars().filter(|c| *c != '_').collect();
    if clean.is_empty() {
        return None;
    }
    let v = i64::from_str_radix(&clean, base).ok()?;
    Some(if neg { -v } else { v })
}

/// `time.ParseDuration`.
pub fn parse_duration(s: &str) -> Option<Duration> {
    let (neg, mut rest) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    if rest == "0" {
        return Some(Duration::ZERO);
    }
    if rest.is_empty() {
        return None;
    }
    let mut total: f64 = 0.0;
    while !rest.is_empty() {
        let num_len = rest
            .bytes()
            .take_while(|b| b.is_ascii_digit() || *b == b'.')
            .count();
        let num = &rest[..num_len];
        if num.is_empty() || num == "." || num.matches('.').count() > 1 {
            return None;
        }
        rest = &rest[num_len..];
        let unit_len = rest
            .bytes()
            .take_while(|b| !b.is_ascii_digit() && *b != b'.')
            .count();
        let unit = &rest[..unit_len];
        rest = &rest[unit_len..];
        let scale: f64 = match unit {
            "ns" => 1.0,
            "us" | "µs" | "μs" => 1e3,
            "ms" => 1e6,
            "s" => 1e9,
            "m" => 60e9,
            "h" => 3600e9,
            _ => return None,
        };
        total += num.parse::<f64>().ok()? * scale;
    }
    if total > i64::MAX as f64 {
        return None;
    }
    // A negative duration sleeps for no time at all.
    Some(if neg {
        Duration::ZERO
    } else {
        Duration::from_nanos(total as u64)
    })
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// `time.Now().Add(d).Unix()`.
pub fn unix_in(hours: i64) -> i64 {
    unix_now() + hours * 3600
}

/// `time.Now().Add(d).UTC().Format(time.RFC3339)`.
pub fn rfc3339_in(hours: i64) -> String {
    let t = unix_in(hours);
    let days = t.div_euclid(86400);
    let secs = t.rem_euclid(86400);
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

/// Polls `cond` every 50ms for up to 30 seconds (the fake's `waitFor`).
pub fn wait_for(cond: impl Fn() -> bool) -> bool {
    for _ in 0..600 {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// `strings.Fields`.
pub fn fields(s: &str) -> Vec<String> {
    s.split_whitespace().map(str::to_string).collect()
}

/// `strings.Cut`.
pub fn cut<'a>(s: &'a str, sep: &str) -> (&'a str, &'a str, bool) {
    match s.split_once(sep) {
        Some((a, b)) => (a, b, true),
        None => (s, "", false),
    }
}

/// `filepath.Base(os.Args[0])`.
pub fn base(p: &str) -> String {
    let t = p.trim_end_matches('/');
    if t.is_empty() {
        return if p.is_empty() { ".".into() } else { "/".into() };
    }
    t.rsplit('/').next().unwrap_or(t).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_behave_like_go() {
        assert_eq!(clean("a//b/../c/"), "a/c");
        assert_eq!(join(&["", ".codex"]), ".codex");
        assert_eq!(join(&["/h/", "x", "y"]), "/h/x/y");
        assert_eq!(dir("child.txt"), ".");
        assert_eq!(dir("a/b/c"), "a/b");
        assert_eq!(rel("/w", "/w/a/b").as_deref(), Some("a/b"));
        assert_eq!(rel("/w", "/x/y").as_deref(), Some("../x/y"));
        assert_eq!(rel("/w", "x"), None);
    }

    #[test]
    fn sscan_reads_go_integers() {
        assert_eq!(sscan_int(" 12abc"), Some(12));
        assert_eq!(sscan_int("0x1f"), Some(31));
        assert_eq!(sscan_int("010"), Some(8));
        assert_eq!(sscan_int("abc"), None);
        assert_eq!(sscan_int("-3"), Some(-3));
    }
}
