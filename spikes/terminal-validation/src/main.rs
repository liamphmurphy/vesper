mod hidden;
mod render;
mod session;

use anyhow::{Context, Result, ensure};
use session::{Session, command, dimensions};
use std::{fs, path::Path, process::Command, time::Instant};

fn main() -> Result<()> {
    let captures = std::env::var_os("TERMINAL_CAPTURE_DIR");
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let cwd = home.join("fixture");
    fs::create_dir(&cwd)?;
    if std::env::args().any(|arg| arg == "--hidden") {
        hidden::measure(home, &cwd)?;
    }
    if let Some(path) = &captures {
        render::measure(Path::new(path))?;
    }
    let start = |program: &str, args: &[&str]| {
        Session::start(command(program, args, home, &cwd)?, dimensions(100, 24))
    };
    let shell = start("/bin/sh", &["-c", "stty raw -echo; printf READY; exec cat"])?;
    shell.until("READY")?;
    let mut echoes = vec![];
    for i in 0..100 {
        let token = format!("\r\necho-{i:03}");
        let now = Instant::now();
        shell.send(token.as_bytes())?;
        shell.until(&token[2..])?;
        echoes.push(now.elapsed());
    }
    echoes.sort();
    println!(
        "PTY write to observed grid, n=100, median {:?}, p95 {:?}",
        echoes[49], echoes[94]
    );
    drop(shell);

    if std::env::args().any(|arg| arg == "--apps") {
        fs::write(cwd.join("sample.txt"), "terminal fixture\n".repeat(120))?;
        let mut editor = start("nvim", &["--clean", "-n", "-i", "NONE", "sample.txt"])?;
        editor.until("terminal fixture")?;
        ensure!(editor.inspect(|g| g.mode().contains(rio_vt::crosswords::Mode::ALT_SCREEN)));
        editor.resize(dimensions(76, 18))?;
        if let Some(path) = &captures {
            render::edit(&editor, Path::new(path))?;
        } else {
            editor.send(b"iedited \x1b")?;
        }
        editor.until("edited terminal fixture")?;
        editor.send(b":wq\r")?;
        editor.finish()?;
        ensure!(fs::read_to_string(cwd.join("sample.txt"))?.starts_with("edited terminal fixture"));
        println!("Neovim edit, resize and save passed");
        let socket = home.join("tmux.sock");
        let mut mux = start(
            "tmux",
            &[
                "-S",
                socket.to_str().unwrap(),
                "-f",
                "/dev/null",
                "new-session",
                "-s",
                "isolated",
                "/bin/sh",
                ";",
                "set-option",
                "-s",
                "exit-unattached",
                "on",
            ],
        )?;
        mux.until("isolated")?;
        mux.resize(dimensions(82, 22))?;
        mux.send(b"stty size\r")?;
        mux.until("21 82")?;
        mux.send(b"exit\r")?;
        mux.finish()?;
        println!("tmux resize and exit passed");
        let mut less = start("less", &["-N", "sample.txt"])?;
        less.until("edited terminal")?;
        less.send(b"G")?;
        less.until("120 terminal fixture")?;
        less.send(b"q")?;
        less.finish()?;
        println!("less navigation passed");
        let mut finder = start(
            "/bin/sh",
            &["-c", "printf 'alpha\\nbeta\\n' | fzf --no-mouse > picked"],
        )?;
        finder.until("alpha")?;
        finder.send(b"beta")?;
        finder.until("1/2")?;
        finder.send(b"\r")?;
        finder.finish()?;
        ensure!(fs::read_to_string(cwd.join("picked"))? == "beta\n");
        println!("fzf selection passed");
        lazygit(home, &cwd).context("lazygit")?;
    }
    Ok(())
}

fn lazygit(home: &Path, cwd: &Path) -> Result<()> {
    ensure!(
        Command::new("git")
            .env_clear()
            .env("HOME", home)
            .env("PATH", std::env::var_os("PATH").unwrap())
            .current_dir(cwd)
            .args(["init", "-q"])
            .status()?
            .success()
    );
    fs::write(
        home.join("config.yml"),
        "gui:\n  showStartupPopups: false\n  showBottomLine: false\ndisableStartupPopups: true\ngit:\n  autoFetch: false\nupdate:\n  method: never\n",
    )?;
    let mut cmd = command("lazygit", &[], home, cwd)?;
    cmd.env("LG_CONFIG_FILE", home.join("config.yml"));
    let mut git = Session::start(cmd, dimensions(120, 32))?;
    git.until("sample.txt")?;
    git.send(b"q")?;
    git.finish()?;
    println!("lazygit repository view passed");
    Ok(())
}
