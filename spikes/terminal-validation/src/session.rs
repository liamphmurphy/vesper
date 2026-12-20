//! Disposable commands for the validation executable. Drive the same PTY and grid as GPUI.
use anyhow::{Context, Result, ensure};
use portable_pty::CommandBuilder;
use std::{env, path::Path};
pub use vesper_terminal::{Grid, Session, dimensions, replay_grid};
// Run only against disposable homes. Preserve executable discovery (including Nix)
// without inheriting the runner's service URLs, credentials or session sockets.
pub fn command(program: &str, args: &[&str], home: &Path, cwd: &Path) -> Result<CommandBuilder> {
    ensure!(
        cwd.is_dir(),
        "working directory unavailable: {}",
        cwd.display()
    );
    ensure!(home.is_dir(), "fixture home unavailable");
    if program.contains('/') {
        ensure!(
            Path::new(program).is_file(),
            "executable unavailable: {program}"
        );
    }
    let mut cmd = CommandBuilder::new(program);
    cmd.env_clear();
    cmd.args(args);
    cmd.cwd(cwd);
    cmd.env("HOME", home);
    cmd.env("PATH", env::var_os("PATH").context("PATH unavailable")?);
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("LANG", "en_US.UTF-8");
    cmd.env("SHELL", "/bin/sh");
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rio_vt::crosswords::pos::{Column, Line, Pos};
    use rio_vt::performer::handler::Processor;
    use rio_vt::{
        crosswords::{
            Mode,
            pos::{Direction, Side},
            search::RegexSearch,
        },
        selection::{Selection, SelectionType},
    };
    use vesper_terminal::{resize_grid, text};

    #[test]
    fn invalid_paths_and_dimensions_fail_without_changing_a_live_shell() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        assert!(command("/missing/terminal-shell", &[], home, home).is_err());
        assert!(command("/bin/sh", &[], home, &home.join("bad")).is_err());
        let cmd = command(
            "/bin/sh",
            &["-c", "stty size; read -r x; stty size; printf done"],
            home,
            home,
        )?;
        let mut session = Session::start(cmd, dimensions(80, 24))?;
        session.until("24 80")?;
        assert!(session.resize(dimensions(0, 0)).is_err());
        assert_eq!(session.inspect(Grid::columns), 80);
        session.resize(dimensions(94, 19))?;
        session.send(b"\r")?;
        session.until("19 94")?;
        session.until("done")?;
        session.finish()
    }

    #[test]
    fn interactive_login_reads_disposable_dotfiles_and_preserves_path() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        let cwd = home.join("work");
        std::fs::create_dir(&cwd)?;
        std::fs::write(home.join(".profile"), "export PROFILE_MARKER=loaded\n")?;
        let cmd = command("/bin/sh", &["-il"], home, &cwd)?;
        assert_eq!(cmd.get_env("PATH"), env::var_os("PATH").as_deref());
        assert!(cmd.iter_full_env_as_str().all(|(key, _)| matches!(
            key,
            "HOME" | "SHELL" | "PATH" | "LANG" | "TERM" | "COLORTERM"
        )));
        let mut shell = Session::start(cmd, dimensions(100, 24))?;
        shell.send(b"printf '%s-%s' \"$PROFILE_MARKER\" \"${PWD##*/}\"; exit\r")?;
        shell.until("loaded-work")?;
        shell.finish()
    }

    #[test]
    fn output_and_replies_stay_with_their_session() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        let mut query = Session::start(
            command(
                "/bin/sh",
                &[
                    "-c",
                    "stty raw -echo; printf '\\033[6n'; dd bs=1 count=6 2>/dev/null | od -An -tx1 | tr -d ' '",
                ],
                home,
                home,
            )?,
            dimensions(80, 24),
        )?;
        let mut other = Session::start(
            command("/bin/sh", &["-c", "printf other"], home, home)?,
            dimensions(80, 24),
        )?;
        other.until("other")?;
        query.until("1b5b313b3152")?;
        assert!(!query.inspect(text).contains("other"));
        query.finish()?;
        other.finish()
    }

    #[test]
    fn fragmented_unicode_search_selection_and_alternate_screen() {
        let mut g = replay_grid(dimensions(80, 24));
        let mut p = Processor::default();
        for b in "test 東京 e\u{301} 🐚".as_bytes() {
            p.advance(&mut g, &[*b]);
        }
        let mut regex = RegexSearch::new("東京").unwrap();
        let found = g
            .search_next(
                &mut regex,
                Pos::new(Line(0), Column(0)),
                Direction::Right,
                Side::Left,
                None,
            )
            .unwrap();
        let mut sel = Selection::new(SelectionType::Simple, *found.start(), Side::Left);
        sel.update(*found.end(), Side::Right);
        g.selection = Some(sel);
        assert_eq!(g.selection_to_string().unwrap(), "東京");
        let original = text(&g);
        assert!(original.contains("e\u{301} 🐚"));
        p.advance(&mut g, b"\x1b[?1049h\x1b[?2004h\x1b[?1006h");
        assert!(
            g.mode()
                .contains(Mode::ALT_SCREEN | Mode::BRACKETED_PASTE | Mode::SGR_MOUSE)
        );
        p.advance(&mut g, b"editor\x1b[?1049l");
        assert_eq!(text(&g), original);
    }

    #[test]
    fn exit_status_is_observable_and_a_new_shell_can_launch() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        for (script, success) in [("exit 7", false), ("exit 0", true)] {
            let mut s = Session::start(
                command("/bin/sh", &["-c", script], tmp.path(), tmp.path())?,
                dimensions(80, 24),
            )?;
            assert_eq!(s.finish().is_ok(), success);
        }
        Ok(())
    }

    #[test]
    fn first_row_prompt_survives_narrowing_and_widening() {
        let mut g = replay_grid(dimensions(100, 24));
        let mut p = Processor::default();
        let prompt =
            "project $ echo 'a moderately long line typed in a large terminal with space to spare'";
        p.advance(&mut g, prompt.as_bytes());
        for width in [42, 35, 100] {
            resize_grid(&mut g, dimensions(width, 24));
            assert_eq!(g.history_size(), 0);
            assert_eq!(text(&g), prompt);
        }
    }

    #[test]
    fn resize_preserves_content_below_cursor_and_existing_scrollback() {
        let mut g = replay_grid(dimensions(80, 6));
        let mut p = Processor::default();
        p.advance(
            &mut g,
            b"long prompt in a mostly empty terminal\x1b[6;1Hfooter\x1b[1;39H",
        );
        resize_grid(&mut g, dimensions(24, 6));
        assert!(text(&g).contains("footer"));
        p.advance(&mut g, b"\x1b[6;1H\r\nline one\r\nline two");
        let history = g.history_size();
        resize_grid(&mut g, dimensions(20, 6));
        assert!(g.history_size() >= history);
        assert!(text(&g).contains("line two"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn zsh_login_and_bracketed_paste_use_isolated_dotfiles() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        std::fs::write(home.join(".zprofile"), "export LOGIN_VALUE=isolated\n")?;
        std::fs::write(home.join(".zshrc"), "PROMPT='fixture-ready> '\n")?;
        let mut cmd = command("/bin/zsh", &["-il"], home, home)?;
        cmd.env("SHELL", "/bin/zsh");
        cmd.env("ZDOTDIR", home);
        let mut shell = Session::start(cmd, dimensions(90, 24))?;
        shell.until("fixture-ready>")?;
        shell.send(b"echo ready-$LOGIN_VALUE\r")?;
        shell.wait_for("login shell ready for paste", |g| {
            text(g).contains("ready-isolated") && g.mode().contains(Mode::BRACKETED_PASTE)
        })?;
        shell.paste("printf '%s' 'hello\nworld' > sample")?;
        shell.until("> sample")?;
        shell.send(b"\rexit\r")?;
        shell.finish()?;
        assert_eq!(
            std::fs::read_to_string(home.join("sample"))?,
            "hello\nworld"
        );
        Ok(())
    }
}
