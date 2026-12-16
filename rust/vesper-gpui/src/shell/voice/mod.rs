//! Local speech only. Never pass message text in process arguments.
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
            if !recording {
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
        // Native vesper:// URLs only address the chat. A ?message= query
        // works for in-app navigation but makes the external URL invalid.
        if let Some(chat) = &d.existing
            && item.is_some_and(|m| !m.id.is_empty())
            && !d.deleted
            && !d.options.temporary
            && d.extra["temporary"] != true
            && let Some(link) = sh_br_deep_link_href_to_vesper(format!("/chat/{chat}"))
        {
            actions = actions.child(button("Copy chat link", Glyph::Link).on_click(
                move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(link.clone()));
                },
            ));
        }
        actions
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
        let pid = process.0.id();
        self.voice.reading = Some(Reading {
            page: i,
            row: n,
            id: d.items.get(n).map(|m| m.id.clone()),
            process,
        });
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
