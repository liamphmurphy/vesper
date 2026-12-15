use super::*;
#[path = "live.rs"]
mod live;
pub(super) use live::Live;
use objc2_foundation::{NSBundle, NSProcessInfo};
use std::{
    io::{BufRead, BufReader},
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Instant,
};

fn helper() -> Option<PathBuf> {
    if NSProcessInfo::processInfo()
        .operatingSystemVersion()
        .majorVersion
        < 26
    {
        return None;
    }
    let bundle = NSBundle::mainBundle();
    if bundle.bundleIdentifier()?.to_string() != "dev.vesper.gpui.local" {
        return None;
    }
    let path =
        PathBuf::from(bundle.executablePath()?.to_string()).with_file_name("VesperDictation");
    path.is_file().then_some(path)
}

#[derive(PartialEq)]
struct Anchor {
    page: usize,
    editor: EntityId,
    chat: Option<String>,
    draft: SharedString,
    cursor: usize,
}

impl Anchor {
    fn capture(i: usize, d: &Document, cx: &App) -> Self {
        let state = d.editor.read(cx);
        Self {
            page: i,
            editor: d.editor.entity_id(),
            chat: d.existing.clone(),
            draft: state.value(),
            cursor: state.cursor(),
        }
    }

    fn current(&self, workspace: &Workspace, cx: &App) -> bool {
        workspace.nav.current() == self.page
            && workspace
                .pages
                .get(self.page)
                .is_some_and(|d| editable(d) && *self == Self::capture(self.page, d, cx))
    }

    fn insert(&self, spoken: &str, d: &mut Document, w: &mut Window, cx: &mut Context<Workspace>) {
        let text = spoken.trim();
        if text.is_empty() {
            d.notice = Some("No speech detected.".into());
            return;
        }
        let Some((left, right)) = self.draft.split_at_checked(self.cursor) else {
            return;
        };
        let before = if !left.is_empty() && !left.ends_with(char::is_whitespace) {
            " "
        } else {
            ""
        };
        let after = if !right.is_empty() && !right.starts_with(char::is_whitespace) {
            " "
        } else {
            ""
        };
        d.editor.update(cx, |state, cx| {
            state.insert(format!("{before}{text}{after}"), w, cx);
            state.focus(w, cx);
        });
    }
}

fn editable(d: &Document) -> bool {
    !d.archived && !d.deleted && !d.mutating && !d.session.as_ref().is_some_and(|s| s.busy)
}

#[derive(PartialEq, Clone, Copy)]
enum Phase {
    Preparing,
    Starting,
    Listening,
    Finishing,
}

pub(super) struct Recording {
    anchor: Anchor,
    process: Process,
    events: Receiver<Value>,
    phase: Phase,
    deadline: Instant,
}

impl Recording {
    fn start(path: PathBuf, anchor: Anchor) -> std::io::Result<Self> {
        let mut process = Process(
            Command::new(path)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?,
        );
        let output = process.0.stdout.take().expect("piped transcript");
        let (tx, events) = mpsc::channel();
        std::thread::Builder::new().spawn(move || {
            for line in BufReader::new(output).lines().map_while(|line| line.ok()) {
                let Ok(event) = serde_json::from_str(&line) else {
                    break;
                };
                if tx.send(event).is_err() {
                    break;
                }
            }
        })?;
        let mut session = Self {
            anchor,
            process,
            events,
            phase: Phase::Preparing,
            deadline: Instant::now() + Duration::from_secs(90),
        };
        session.send("start")?;
        Ok(session)
    }

    fn send(&mut self, command: &str) -> std::io::Result<()> {
        writeln!(
            self.process.0.stdin.as_mut().expect("piped commands"),
            "{command}"
        )
    }

    fn finish(&mut self) -> std::io::Result<()> {
        self.phase = Phase::Finishing;
        self.deadline = Instant::now() + Duration::from_secs(5);
        self.send("finish")
    }
}

impl Workspace {
    pub(in crate::shell) fn voice_button(
        &self,
        i: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        if self.voice.live.is_some() {
            return div().hidden().into_any_element();
        }
        let Some(path) = helper() else {
            return div().hidden().into_any_element();
        };
        let phase = self.voice.recording.as_ref().map(|s| s.phase);
        if phase.is_none() && !editable(&self.pages[i]) {
            return div().hidden().into_any_element();
        }
        let (title, icon) = match phase {
            None => ("Dictate", Glyph::Mic),
            Some(Phase::Listening) => ("Finish dictation", Glyph::Square),
            Some(Phase::Finishing) => ("Cancel transcription", Glyph::X),
            Some(_) => ("Cancel dictation", Glyph::X),
        };
        let dictate = Button::new("chat-dictation")
            .small()
            .ghost()
            .icon(icon)
            .accessibility_label(title)
            .tooltip(title)
            .when(phase.is_some(), |b| {
                b.text_color(rgb(0xff756c)).label(match phase {
                    Some(Phase::Listening) => "Stop",
                    Some(Phase::Finishing) => "Finishing…",
                    _ => "Preparing…",
                })
            })
            .on_click(cx.listener(move |this, _, w, cx| {
                this.toggle_dictation(i, path.clone(), w, cx);
            }));
        div()
            .flex()
            .items_center()
            .child(dictate)
            .when(phase.is_none() && self.live_available(i, cx), |row| {
                row.child(self.waveform(i, cx))
            })
            .into_any_element()
    }

    fn toggle_dictation(
        &mut self,
        i: usize,
        path: PathBuf,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.voice.live.is_some() {
            return;
        }
        self.voice.paused = None;
        if let Some(mut session) = self.voice.recording.take() {
            if session.phase == Phase::Listening {
                if session.finish().is_ok() {
                    self.voice.recording = Some(session);
                } else {
                    self.pages[i].notice = Some("Dictation interrupted.".into());
                }
            }
            cx.notify();
            return;
        }
        let anchor = Anchor::capture(i, &self.pages[i], cx);
        let detail = concat!(
            "Speech is transcribed on this Mac. Stop to insert text at the cursor without sending. ",
            "Switching chats or editing the draft cancels dictation."
        );
        let consent = w.prompt(
            PromptLevel::Info,
            "Use the microphone for this draft?",
            Some(detail),
            &["Cancel", "Start Dictation"],
            cx,
        );
        cx.spawn_in(w, async move |this, cx| {
            if !matches!(consent.await, Ok(1)) {
                return;
            }
            let Ok(Some(pid)) = this.update_in(cx, |this, w, cx| {
                if !w.is_window_active()
                    || !anchor.current(this, cx)
                    || this.voice.recording.is_some()
                    || this.voice.live.is_some()
                {
                    return None;
                }
                this.voice.reading = None;
                cx.notify();
                match Recording::start(path, anchor) {
                    Ok(session) => {
                        let pid = session.process.0.id();
                        this.voice.recording = Some(session);
                        Some(pid)
                    }
                    Err(_) => {
                        this.pages[i].notice = Some("Could not start dictation.".into());
                        None
                    }
                }
            }) else {
                return;
            };
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                let active = this.update_in(cx, |this, w, cx| this.poll_microphone(pid, w, cx));
                if !matches!(active, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn poll_microphone(&mut self, pid: u32, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(session) = self.voice.recording.as_ref() else {
            return false;
        };
        if session.process.0.id() != pid {
            return false;
        }
        if !session.anchor.current(self, cx)
            || (session.phase != Phase::Preparing && !w.is_window_active())
        {
            self.voice.recording = None;
            cx.notify();
            return false;
        }
        let session = self.voice.recording.as_mut().unwrap();
        let doc = &mut self.pages[session.anchor.page];
        let event = session.events.try_recv();
        match event {
            Ok(value) if value["error"].is_string() => {
                doc.notice = value["error"].as_str().map(str::to_owned)
            }
            Ok(value) if value["ready"].is_string() && session.phase == Phase::Preparing => {
                if w.is_window_active() && session.send("listen").is_ok() {
                    session.phase = Phase::Starting;
                    session.deadline = Instant::now() + Duration::from_secs(10);
                    return true;
                }
                doc.notice = Some("Dictation cancelled. Try again with this window active.".into());
            }
            Ok(value) if value["listening"].is_string() && session.phase == Phase::Starting => {
                session.phase = Phase::Listening;
                session.deadline = Instant::now() + Duration::from_secs(115);
                cx.notify();
                return true;
            }
            Ok(value) if session.phase == Phase::Finishing && value["text"].is_string() => {
                session
                    .anchor
                    .insert(value["text"].as_str().unwrap(), doc, w, cx);
            }
            Err(TryRecvError::Empty) if Instant::now() < session.deadline => return true,
            Err(TryRecvError::Empty) => {
                if session.phase == Phase::Listening && session.finish().is_ok() {
                    cx.notify();
                    return true;
                }
                doc.notice = Some("Dictation timed out.".into());
            }
            _ => doc.notice = Some("Dictation interrupted.".into()),
        }
        self.voice.recording = None;
        cx.notify();
        false
    }
}
