//! Audio stays in memory in the bundled reader. Dropping the command sender stops playback.
use super::*;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    rc::Rc,
    sync::mpsc,
    time::Duration,
};

#[derive(Default)]
struct Position {
    ms: i64,
    duration: i64,
    playing: bool,
}
pub(in crate::shell::hub::tools::pages) struct Session {
    token: Rc<()>,
    commands: mpsc::Sender<String>,
    pos: Position,
    follow: bool,
    pub(super) active: Option<usize>,
    pub(super) scroll: ScrollHandle,
}

fn run(
    bytes: Vec<u8>,
    commands: mpsc::Receiver<String>,
    updates: async_channel::Sender<Position>,
) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    let mut player = {
        let mut cmd = Command::new(std::env::current_exe()?.with_file_name("VesperReader"));
        cmd.env_clear().arg("Meeting.m4a").arg("--recording");
        cmd
    };
    #[cfg(target_os = "linux")]
    let mut player = {
        let mut cmd = Command::new("/usr/bin/python3");
        cmd.args(["-I", "-u", "-c", include_str!("playback.py")])
            .env_remove("SECRETS_KEY")
            .env_remove("VESPER_SCRATCH_SECRETS_KEY");
        cmd
    };
    let mut child = player
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let result = (|| {
        let mut input = child.stdin.take().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        input.write_all(&(bytes.len() as u64).to_be_bytes())?;
        input.write_all(&bytes)?;
        drop(bytes);
        let mut playing = false;
        loop {
            let command = if playing {
                match commands.recv_timeout(Duration::from_millis(200)) {
                    Ok(s) => s,
                    Err(mpsc::RecvTimeoutError::Timeout) => "status".into(),
                    Err(_) => break,
                }
            } else if let Ok(s) = commands.recv() {
                s
            } else {
                break;
            };
            writeln!(input, "{command}")?;
            let line = lines.next().transpose()?.unwrap_or_default();
            let parts = line
                .split_whitespace()
                .map(str::parse::<i64>)
                .collect::<Result<Vec<_>, _>>();
            let Ok([ms, duration, state]) = parts.as_deref() else {
                return Err(std::io::Error::other("Missing playback position"));
            };
            playing = *state == 1;
            if updates
                .send_blocking(Position {
                    ms: *ms,
                    duration: *duration,
                    playing,
                })
                .is_err()
            {
                break;
            }
        }
        Ok(())
    })();
    let _ = child.kill();
    let _ = child.wait();
    result
}

fn segment(rows: &[Value], ms: i64) -> Option<usize> {
    rows.iter()
        .rposition(|r| n(r, "start_ms") <= ms && (r["end_ms"].is_null() || ms < n(r, "end_ms")))
}
pub(super) fn clock(ms: i64) -> String {
    format!("{:02}:{:02}", ms / 60000, ms / 1000 % 60)
}

impl Workspace {
    pub(super) fn play_recording(&mut self, id: String, ms: i64, w: &mut Window, cx: &mut Cx) {
        if self.selected(Recorder) != id {
            return;
        }
        if let Some(session) = &self.hub.tools.pages.playback {
            let _ = session.commands.send(ms.to_string());
            return;
        }
        let local = id.is_empty();
        let rx = if local {
            let Some(take) = &self.hub.tools.pages.pending_audio else {
                return;
            };
            let (tx, rx) = async_channel::bounded(1);
            let _ = tx.try_send(Ok(take.bytes.clone()));
            rx
        } else {
            let Some(client) = &self.client else { return };
            client.recording_audio(id.clone(), None)
        };
        let epoch = self.account.epoch;
        let (commands, queue) = mpsc::channel();
        let _ = commands.send(ms.to_string());
        let token = Rc::new(());
        self.hub.tools.pages.playback = Some(Session {
            token: token.clone(),
            commands,
            pos: Position::default(),
            active: None,
            follow: local,
            scroll: ScrollHandle::new(),
        });
        cx.spawn_in(w, async move |this, cx| {
            let current = |s: &Workspace| {
                s.account.epoch == epoch
                    && s.selected(Recorder) == id
                    && s.route() == Some(Route::Page(Recorder))
                    && s.hub
                        .tools
                        .pages
                        .playback
                        .as_ref()
                        .is_some_and(|p| Rc::ptr_eq(&p.token, &token))
            };
            if let Ok(Ok(bytes)) = rx.recv().await {
                if !this.update_in(cx, |s, _, _| current(s)).unwrap_or(false) {
                    return;
                }
                let (tx, updates) = async_channel::bounded(2);
                std::thread::spawn(move || {
                    let _ = run(bytes, queue, tx);
                });
                while let Ok(pos) = updates.recv().await {
                    if !this
                        .update_in(cx, |s, _, cx| {
                            if !current(s) {
                                return false;
                            }
                            let active = if local {
                                s.hub
                                    .tools
                                    .pages
                                    .pending_audio
                                    .as_ref()
                                    .and_then(|a| segment(&a.segments, pos.ms))
                            } else {
                                segment(array(s.hub.data("Recording"), "segments"), pos.ms)
                            };
                            let session = s.hub.tools.pages.playback.as_mut().unwrap();
                            if session.follow
                                && active != session.active
                                && let Some(ix) = active
                            {
                                session.scroll.scroll_to_item(ix);
                            }
                            session.active = active;
                            session.pos = pos;
                            cx.notify();
                            true
                        })
                        .unwrap_or(false)
                    {
                        return;
                    }
                }
            }
            let _ = this.update_in(cx, |s, _, cx| {
                if current(s) {
                    s.stop_playback();
                    s.hub.notice = Some("Playback unavailable. Select Play to retry.".into());
                    cx.notify()
                }
            });
        })
        .detach();
    }

    pub(super) fn preview_bar(&self, take: &Recording, cx: &Cx) -> Div {
        let session = self.hub.tools.pages.playback.as_ref();
        let pos = session.map_or(0, |p| p.pos.ms);
        let playing = session.is_some_and(|p| p.pos.playing);
        let toggle = link(
            "preview",
            if playing { "Ⅱ" } else { "▷" },
            cx,
            move |s, w, cx| {
                if let Some(p) = &s.hub.tools.pages.playback {
                    let _ = p.commands.send(
                        if playing {
                            "pause"
                        } else if p.pos.ms >= p.pos.duration {
                            "0"
                        } else {
                            "resume"
                        }
                        .into(),
                    );
                } else {
                    s.play_recording(String::new(), 0, w, cx)
                }
            },
        )
        .tooltip(if playing { "Pause" } else { "Play" })
        .primary()
        .rounded_full()
        .size(rems(2.25))
        .p_0();
        let count = take
            .levels
            .len()
            .clamp(1, if self.roomy(cx) { 96 } else { 42 });
        let count = if take.levels.is_empty() { 40 } else { count };
        let bars = row().gap_0().h(px(40.)).children((0..count).map(|i| {
            let start = take.duration * i as i64 / count as i64;
            let end = take.duration * (i + 1) as i64 / count as i64;
            let level = take.levels
                [i * take.levels.len() / count..(i + 1) * take.levels.len() / count]
                .iter()
                .copied()
                .max()
                .unwrap_or(0);
            div()
                .id(("seek-take", i))
                .flex()
                .flex_1()
                .h_full()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_click(
                    cx.listener(move |s, _, w, cx| s.play_recording(String::new(), start, w, cx)),
                )
                .child(
                    div()
                        .w(relative(0.57))
                        .max_w(px(4.))
                        .rounded_full()
                        .h(px(if start <= pos && pos < end {
                            38.
                        } else {
                            3. + level as f32 * 0.53
                        }))
                        .bg(rgb(if start <= pos { BLUE } else { hig::SOFT })),
                )
        }));
        panel().p_4().child(
            row().gap_4().child(toggle).child(
                stack().flex_1().child(bars).child(
                    row()
                        .justify_between()
                        .child(meta(clock(pos)).text_color(rgb(BLUE)))
                        .child(meta(clock(take.duration))),
                ),
            ),
        )
    }

    pub(super) fn playback_bar(&self, id: &str, available: bool, cx: &Cx) -> Div {
        let id = id.to_owned();
        let Some(p) = &self.hub.tools.pages.playback else {
            return row().child(
                link("play", "Play", cx, move |s, w, cx| {
                    s.play_recording(id.clone(), 0, w, cx)
                })
                .disabled(!available),
            );
        };
        let mut bar = row()
            .flex_wrap()
            .child(link("stop-recording", "Stop", cx, |s, _, _| {
                s.stop_playback()
            }));
        if p.pos.duration == 0 {
            return bar.child(muted("Loading audio…"));
        }
        let playing = p.pos.playing;
        let mut controls = row()
            .flex_wrap()
            .child(link(
                "toggle-play",
                if playing { "Pause" } else { "Resume" },
                cx,
                move |s, _, _| {
                    if let Some(p) = &s.hub.tools.pages.playback {
                        let _ = p
                            .commands
                            .send(if playing { "pause" } else { "resume" }.into());
                    }
                },
            ))
            .child(muted(format!(
                "{} / {}",
                clock(p.pos.ms),
                clock(p.pos.duration)
            )));
        for (delta, name) in [(-10000, "−10 s"), (10000, "+10 s")] {
            controls = controls.child(link(name, name, cx, move |s, _, _| {
                if let Some(p) = &s.hub.tools.pages.playback {
                    let _ = p
                        .commands
                        .send((p.pos.ms + delta).clamp(0, p.pos.duration - 1).to_string());
                }
            }));
        }
        bar =
            bar.child(controls)
                .child(
                    tab("follow-audio", "Follow transcript", p.follow).on_click(cx.listener(
                        |s, _, _, cx| {
                            if let Some(p) = &mut s.hub.tools.pages.playback {
                                p.follow = !p.follow;
                                if p.follow
                                    && let Some(i) = p.active
                                {
                                    p.scroll.scroll_to_item(i);
                                }
                            }
                            cx.notify()
                        },
                    )),
                );
        bar
    }
}
#[core::prelude::v1::test]
fn transcript_respects_gaps_and_exact_seeks() {
    let rows = [
        json!({"start_ms":0,"end_ms":50}),
        json!({"start_ms":100,"end_ms":200}),
    ];
    assert_eq!(segment(&rows, 100), Some(1));
    assert_eq!(segment(&rows, 50), None);
    assert_eq!(segment(&rows, 0), Some(0));
}

#[cfg(feature = "snapshots")]
pub(in crate::shell::hub::tools::pages) fn sample() -> (Session, mpsc::Receiver<String>) {
    let (commands, queue) = mpsc::channel();
    (
        Session {
            token: Rc::new(()),
            commands,
            pos: Position {
                ms: 12000,
                duration: 16000,
                playing: true,
            },
            active: Some(1),
            follow: false,
            scroll: ScrollHandle::new(),
        },
        queue,
    )
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn recording_controls_reuse_and_close_the_session(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let _handle = cx.open_window(size(px(760.), px(760.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.open_page(Recorder, "one", w, cx);
            let (session, rx) = sample();
            s.hub.tools.pages.playback = Some(session);
            s.play_recording("one".into(), 3000, w, cx);
            s.play_recording("one".into(), 1000, w, cx);
            assert_eq!(rx.try_recv().unwrap(), "3000");
            assert_eq!(rx.try_recv().unwrap(), "1000");
            s.set_page_id(Recorder, "two");
            assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected));
            s.set_page_id(Recorder, "");
            let (session, rx) = sample();
            s.hub.tools.pages.playback = Some(session);
            // A stale saved recording cannot seek the local take.
            s.play_recording("one".into(), 1000, w, cx);
            s.play_recording(String::new(), 6200, w, cx);
            assert_eq!(rx.try_recv().unwrap(), "6200");
            s.stop_playback();
            assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        });
        gpui_component::Root::new(ws, w, cx)
    });
    cx.run_until_parked();
}
