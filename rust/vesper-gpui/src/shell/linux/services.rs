//! The bus helper receives no session credentials or conversation contents.
use super::{Event, Sender};
use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
};

fn helper(action: &str) -> Command {
    let mut cmd = Command::new("/usr/bin/python3");
    cmd.args(["-I", "-u", "-c", include_str!("portal.py"), action])
        .env_remove("VESPER_SCRATCH_SECRETS_KEY")
        .env_remove("SECRETS_KEY");
    cmd
}
pub(super) fn listen(tx: Sender<Event>) {
    std::thread::spawn(move || {
        let Ok(mut child) = helper("listen")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
        else {
            return;
        };
        let reader = BufReader::new(child.stdout.take().unwrap());
        for msg in reader.lines().map_while(Result::ok) {
            let event = match msg.as_str() {
                "activate" => Event::Open(String::new()),
                "capture" => Event::Open("/capture".into()),
                "screenshot" => {
                    screenshot(tx.clone(), "screenshot");
                    continue;
                }
                "denied" => Event::Warning(
                    "Global shortcuts unavailable. Use Ctrl+Alt+N or Ctrl+Alt+S in Vesper.",
                ),
                _ => continue,
            };
            if tx.send_blocking(event).is_err() {
                break;
            }
        }
        let _ = child.wait();
    });
}

pub(crate) fn open_preview(path: &std::path::Path) -> bool {
    helper("open")
        .arg(path)
        .output()
        .is_ok_and(|out| out.status.success() && out.stdout.is_empty())
}

pub(super) fn screenshot(tx: Sender<Event>, action: &'static str) {
    std::thread::spawn(move || {
        let event = match helper(action).output() {
            Ok(out) if out.status.success() && out.stdout.trim_ascii() != b"failed" => {
                if out.stdout.is_empty() {
                    return;
                }
                let Ok(uri) = std::str::from_utf8(&out.stdout) else {
                    return;
                };
                let Some(path) = url::Url::parse(uri.trim())
                    .ok()
                    .and_then(|u| u.to_file_path().ok())
                    .filter(|p| p.is_file())
                else {
                    return;
                };
                Event::Screenshot(path)
            }
            _ => Event::Warning("Screenshot unavailable. Check your desktop portal."),
        };
        let _ = tx.send_blocking(event);
    });
}

pub(super) fn notify(tx: Sender<Event>, description: &'static str, path: String) {
    if std::env::var("VESPER_NOTIFICATIONS").as_deref() == Ok("0") {
        return;
    }
    std::thread::spawn(move || {
        if let Ok(out) = Command::new("notify-send")
            .args([
                "--app-name=Vesper",
                "--icon=dev.vesper.Desktop",
                "--action=open=Open",
                "--expire-time=15000",
                "Vesper",
                description,
            ])
            .output()
            && out.status.success()
            && out.stdout.trim_ascii() == b"open"
        {
            let _ = tx.send_blocking(Event::Open(path));
        }
    });
}
