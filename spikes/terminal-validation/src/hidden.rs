//! Sample the host process separately from the child programs and the GPU.
use crate::session::{Session, command, dimensions};
use anyhow::{Context, Result, ensure};
use std::{
    path::Path,
    process::{self, Command},
    thread,
    time::Duration,
};

fn sample() -> Result<(i64, String)> {
    let output = Command::new("ps")
        .args(["-o", "rss=,time=", "-p", &process::id().to_string()])
        .output()?;
    ensure!(output.status.success(), "ps failed");
    let mut fields = std::str::from_utf8(&output.stdout)?.split_whitespace();
    Ok((
        fields.next().context("missing RSS")?.parse()?,
        fields.next().context("missing CPU time")?.to_owned(),
    ))
}

pub fn measure(home: &Path, cwd: &Path) -> Result<()> {
    let start = || {
        Session::start(
            command(
                "/bin/sh",
                &[
                    "-c",
                    "printf 'ready\\n'; read -r line; seq 1 20000; printf 'complete\\n'; read -r line",
                ],
                home,
                cwd,
            )?,
            dimensions(100, 24),
        )
    };
    let warm = start()?;
    warm.until("ready")?;
    drop(warm);
    let baseline = sample()?.0;
    let sessions = (0..8).map(|_| start()).collect::<Result<Vec<_>>>()?;
    for s in &sessions {
        s.until("ready")?;
    }
    let empty = sample()?;
    thread::sleep(Duration::from_secs(2));
    let idle = sample()?;
    for s in &sessions {
        s.send(b"\r")?;
    }
    for s in &sessions {
        s.until("complete")?;
        ensure!(
            s.inspect(|grid| grid.history_size()) == 10000,
            "scrollback limit mismatch"
        );
    }
    let full = sample()?;
    println!(
        "8 hidden sessions, host RSS delta per session {} KiB empty, {} KiB with 10k history. Host CPU time over 2s idle {} → {}",
        (empty.0 - baseline) / 8,
        (full.0 - baseline) / 8,
        empty.1,
        idle.1
    );
    for mut session in sessions {
        session.send(b"\r")?;
        session.finish()?;
    }
    Ok(())
}
