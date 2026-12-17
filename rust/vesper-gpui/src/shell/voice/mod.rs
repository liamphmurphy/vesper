//! Persona speech for saved answers with a local voice fallback. Never pass message text in process arguments.
use super::*;
use crate::shell::style as hig;
use gpui_kit_assets::IconName as Glyph;
use std::{
    io::Write,
    process::{Child, Command, Stdio},
    time::Duration,
};
use vesper_client_shell::{
    bridge::deep_links::sh_br_deep_link_href_to_vesper,
    workspace::command_palette::sh_ws_cp_plain_excerpt,
};

#[cfg(target_os = "macos")]
mod dictation;
#[cfg(any(target_os = "macos", test))]
mod turn;

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Reading {
    page: usize,
    row: usize,
    id: Option<String>,
    process: Process,
    #[cfg(target_os = "macos")]
    play: Option<Playback>,
}

#[derive(Default)]
pub(super) struct Voice {
    reading: Option<Reading>,
    #[cfg(target_os = "macos")]
    recording: Option<dictation::Recording>,
    #[cfg(target_os = "macos")]
    live: Option<dictation::Live>,
    #[cfg(target_os = "macos")]
    paused: Option<usize>,
}

fn synthesizer() -> Option<&'static str> {
    static PROGRAM: std::sync::OnceLock<Option<&str>> = std::sync::OnceLock::new();
    *PROGRAM.get_or_init(|| {
        #[cfg(target_os = "macos")]
        let paths = ["/usr/bin/say"];
        #[cfg(target_os = "linux")]
        let paths = ["/usr/bin/espeak-ng", "/usr/bin/espeak"];
        paths
            .into_iter()
            .find(|path| std::path::Path::new(path).is_file())
    })
}

#[cfg(target_os = "macos")]
struct Playback {
    commands: async_channel::Sender<String>,
    status: async_channel::Receiver<String>,
    label: String,
    paused: bool,
    speed: usize,
}
#[cfg(target_os = "macos")]
const RATES: [f32; 5] = [1., 1.25, 1.5, 2., 0.75];
impl Workspace {
    #[cfg(target_os = "linux")]
    pub(super) fn voice_button(&self, _: usize, _: &mut Context<Self>) -> impl IntoElement + use<> {
        div().hidden()
    }

    #[cfg(target_os = "linux")]
    pub(super) fn live_voice_bar(
        &self,
        _: usize,
        _: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        div().hidden()
    }

    pub(super) fn media_actions(
        &self,
        i: usize,
        n: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let d = &self.pages[i];
        let mut actions = div().flex().items_center().gap_1();
        let button = |name: &'static str, icon: Glyph| {
            Button::new((name, n))
                .small()
                .ghost()
                .icon(icon)
                .tooltip(name)
                .accessibility_label(name)
        };
        let item = d.items.get(n);
        if let Some(program) = synthesizer()
            && d.page
                .messages
                .get(n)
                .is_some_and(|m| !m.body.trim().is_empty())
        {
            let playing = self.voice.reading.as_ref().is_some_and(|r| {
                r.page == i && r.row == n && r.id.as_deref() == item.map(|m| m.id.as_str())
            });
            #[cfg(target_os = "macos")]
            let recording = self.voice.recording.is_some() || self.voice.live.is_some();
            #[cfg(target_os = "linux")]
            let recording = false;
            if !recording && (playing || d.existing.is_none()) {
                #[cfg(target_os = "macos")]
                if playing
                    && let Some(play) = self.voice.reading.as_ref().and_then(|r| r.play.as_ref())
                {
                    actions = actions.child(div().text_xs().child(play.label.clone()));
                    for (key, name) in [
                        (
                            "pause",
                            if play.paused {
                                "Resume".into()
                            } else {
                                "Pause".to_string()
                            },
                        ),
                        ("rate", format!("{}×", RATES[play.speed])),
                    ] {
                        actions = actions.child(
                            Button::new((key, n)).small().ghost().label(name).on_click(
                                cx.listener(move |s, _, _, cx| {
                                    if let Some(p) =
                                        s.voice.reading.as_mut().and_then(|r| r.play.as_mut())
                                    {
                                        let cmd = if key == "rate" {
                                            p.speed = (p.speed + 1) % RATES.len();
                                            format!("rate {}", RATES[p.speed])
                                        } else {
                                            p.paused = !p.paused;
                                            "toggle".into()
                                        };
                                        let _ = p.commands.try_send(cmd);
                                        cx.notify()
                                    }
                                }),
                            ),
                        )
                    }
                }
                let control = if playing {
                    button("Stop reading", Glyph::Square).text_color(rgb(hig::BLUE))
                } else {
                    button("Read aloud", Glyph::Volume2)
                };
                actions = actions.child(control.on_click(cx.listener(move |this, _, w, cx| {
                    #[cfg(target_os = "macos")]
                    if this.voice.live.is_some() || this.voice.recording.is_some() {
                        return;
                    }
                    this.voice.reading = None;
                    if !playing {
                        this.read_message(i, n, program, w, cx);
                    }
                    cx.notify();
                })));
            }
        }
        actions
    }
    pub(super) fn chat_link_for_reply(&self, n: usize) -> Option<String> {
        let d = &self.pages[self.nav.current()];
        let item = d.items.get(n);
        // Native vesper:// URLs only address the chat. A ?message= query
        // works for in-app navigation but makes the external URL invalid.
        if let Some(chat) = &d.existing
            && item.is_some_and(|m| !m.id.is_empty())
            && !d.deleted
            && !d.options.temporary
            && d.extra["temporary"] != true
            && let Some(link) = sh_br_deep_link_href_to_vesper(format!("/chat/{chat}"))
        {
            return Some(link);
        }
        None
    }
    pub(super) fn can_read(&self, i: usize, n: usize) -> bool {
        #[cfg(target_os = "macos")]
        if self.voice.live.is_some() || self.voice.recording.is_some() {
            return false;
        }
        synthesizer().is_some()
            && self.pages[i]
                .page
                .messages
                .get(n)
                .is_some_and(|m| !m.body.trim().is_empty())
            && !self
                .voice
                .reading
                .as_ref()
                .is_some_and(|r| r.page == i && r.row == n)
    }
    pub(super) fn start_reading(
        &mut self,
        i: usize,
        n: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.can_read(i, n)
            && let Some(program) = synthesizer()
        {
            self.voice.reading = None;
            self.read_message(i, n, program, w, cx);
            cx.notify()
        }
    }
    fn read_message(
        &mut self,
        i: usize,
        n: usize,
        program: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let d = &mut self.pages[i];
        let Some(message) = d.page.messages.get(n) else {
            return;
        };
        #[cfg(target_os = "macos")]
        if let Some(helper) = std::env::current_exe()
            .ok()
            .map(|p| p.with_file_name("VesperReader"))
            .filter(|p| p.is_file())
            && let Ok(mut child) = Command::new(helper)
                .args(["Voice", "--speak"])
                .env_clear()
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
        {
            use base64::{Engine, engine::general_purpose::STANDARD};
            use std::io::BufRead;
            let mut input = child.stdin.take().unwrap();
            let output = child.stdout.take().unwrap();
            let (commands, rx) = async_channel::unbounded::<String>();
            let (tx, status) = async_channel::unbounded();
            let speech = match (&self.client, &d.existing, d.items.get(n)) {
                (Some(client), Some(chat), Some(item))
                    if item.role == "assistant"
                        && !d.options.temporary
                        && d.extra["temporary"] != true =>
                {
                    Some(client.speech(chat.clone(), item.id.clone()))
                }
                _ => None,
            };
            let text = message.body.clone();
            std::thread::spawn(move || {
                let audio = speech
                    .and_then(|rx| rx.recv_blocking().ok()?.ok())
                    .filter(|a| a.starts_with(b"RIFF"))
                    .map(|a| STANDARD.encode(a));
                let body = sh_ws_cp_plain_excerpt(text, i64::MAX);
                if writeln!(input, "{}", serde_json::json!({"speech":audio,"body":body})).is_err() {
                    return;
                }
                while let Ok(cmd) = rx.recv_blocking() {
                    if writeln!(input, "{cmd}").is_err() {
                        break;
                    }
                }
            });
            std::thread::spawn(move || {
                for line in std::io::BufReader::new(output)
                    .lines()
                    .map_while(Result::ok)
                {
                    let _ = tx.try_send(line);
                }
            });
            let play = Playback {
                commands,
                status,
                label: "Loading voice…".into(),
                paused: false,
                speed: 0,
            };
            self.voice.reading = Some(Reading {
                page: i,
                row: n,
                id: d.items.get(n).map(|m| m.id.clone()),
                process: Process(child),
                play: Some(play),
            });
            return self.watch_reading(i, n, w, cx);
        }
        let mut command = Command::new(program);
        #[cfg(target_os = "linux")]
        command.arg("--stdin");
        let Ok(child) = command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            d.notice = Some("Could not start the system speech synthesizer.".into());
            return;
        };
        let mut process = Process(child);
        let mut input = process.0.stdin.take().expect("piped speech input");
        let body = message.body.clone();
        // A long message can fill the pipe while the synthesizer speaks.
        let writer = std::thread::Builder::new().spawn(move || {
            // Preserve fenced code as text while dropping inline Markdown and link targets.
            let plain = sh_ws_cp_plain_excerpt(body.replace("```", ""), i64::MAX);
            let text = if plain.is_empty() { &body } else { &plain };
            // Do not let message content set embedded synthesizer commands.
            let text = text.replace("[[", "[ [");
            input.write_all(text.as_bytes())
        });
        if writer.is_err() {
            d.notice = Some("Could not read this message.".into());
            return;
        }
        self.voice.reading = Some(Reading {
            page: i,
            row: n,
            id: d.items.get(n).map(|m| m.id.clone()),
            process,
            #[cfg(target_os = "macos")]
            play: None,
        });
        self.watch_reading(i, n, w, cx)
    }
    fn watch_reading(&self, i: usize, n: usize, w: &mut Window, cx: &mut Context<Self>) {
        let pid = self.voice.reading.as_ref().unwrap().process.0.id();
        cx.spawn_in(w, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(125))
                    .await;
                if !matches!(
                    this.update_in(cx, |this, _, cx| {
                        let Some(r) = &mut this.voice.reading else {
                            return false;
                        };
                        if r.process.0.id() != pid {
                            return false;
                        }
                        #[cfg(target_os = "macos")]
                        if let Some(play) = &mut r.play
                            && let Ok(text) = play.status.try_recv()
                        {
                            play.label = text;
                            cx.notify()
                        }
                        if let Some(d) = this.pages.get_mut(i)
                            && this.nav.current() == i
                            && !d.deleted
                            && d.items.get(n).map(|m| m.id.as_str()) == r.id.as_deref()
                            && d.page.messages.get(n).is_some()
                        {
                            match r.process.0.try_wait() {
                                Ok(None) => return true,
                                Ok(Some(status)) if status.success() => {}
                                _ => {
                                    d.notice = Some(
                                        "The system speech synthesizer stopped unexpectedly."
                                            .into(),
                                    )
                                }
                            }
                        }
                        this.voice.reading = None;
                        cx.notify();
                        false
                    }),
                    Ok(true)
                ) {
                    break;
                }
            }
        })
        .detach();
    }
}
