use super::*;
use crate::shell::style as hig;
use std::rc::Rc;

pub(in crate::shell::voice) struct Live {
    token: Rc<()>,
    anchor: Anchor,
    tab: usize,
    generation: u64,
    choices: crate::live::Choices,
    messages: usize,
    tail: Option<String>,
    stage: Stage,
    _context: Subscription,
    focus_watch: Option<[Subscription; 2]>,
}

enum Stage {
    Confirming,
    Capture(Recording),
    Waiting { spoken: String, deadline: Instant },
    Cooldown(Instant),
}

impl Live {
    fn valid(&self, ws: &Workspace, cx: &App) -> bool {
        let i = self.anchor.page;
        let Some(d) = ws.pages.get(i) else {
            return false;
        };
        let waiting = matches!(self.stage, Stage::Waiting { .. });
        let a = &self.choices;
        let b = &d.options;
        ws.nav.active() == self.tab
            && ws.live_context(i, cx, waiting)
            && self.anchor == Anchor::capture(i, d, cx)
            && a.persona == b.persona
            && a.model == b.model
            && a.repo == b.repo
            && a.space == b.space
            && a.effort == b.effort
            && a.harness == b.harness
            && a.temporary == b.temporary
            && (waiting
                || self.generation == d.generation
                    && self.messages == d.items.len()
                    && self.tail == d.items.last().map(|m| m.id.clone()))
    }

    fn status(&self) -> &'static str {
        match &self.stage {
            Stage::Confirming => "Awaiting confirmation",
            Stage::Capture(r) => match r.phase {
                Phase::Preparing => "Preparing microphone…",
                Phase::Starting | Phase::Listening => "Listening · auto-send on",
                Phase::Finishing => "Transcribing…",
            },
            Stage::Waiting { .. } => "Paused · waiting for reply",
            Stage::Cooldown(_) => "Paused · resuming soon",
        }
    }

    fn start(&mut self, d: &Document, cx: &App) -> Option<()> {
        self.stage = Stage::Capture(
            Recording::start(helper()?, Anchor::capture(self.anchor.page, d, cx)).ok()?,
        );
        Some(())
    }

    // None revokes consent and drops the helper, including any unread final text.
    fn advance(
        &mut self,
        ws: &mut Workspace,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Option<()> {
        let now = Instant::now();
        let i = self.anchor.page;
        let d = &ws.pages[i];
        match &mut self.stage {
            Stage::Confirming => return None,
            Stage::Waiting { spoken, deadline } => {
                if now >= *deadline {
                    return None;
                }
                if d.session.as_ref()?.busy {
                    return Some(());
                }
                let (old, new) = d.items.split_at_checked(self.messages)?;
                if old.last().map(|m| &m.id) != self.tail.as_ref() {
                    return None;
                }
                let previous = old
                    .iter()
                    .rev()
                    .find(|m| m.role == "assistant")
                    .map(|m| m.id.as_str());
                let delay = turn::reopen(previous, spoken, new)?;
                self.messages = d.items.len();
                self.tail = d.items.last().map(|m| m.id.clone());
                self.generation = d.generation;
                self.stage = Stage::Cooldown(now + delay);
            }
            Stage::Cooldown(until) => {
                if now < *until {
                    return Some(());
                }
                self.start(d, cx)?;
            }
            Stage::Capture(r) => {
                if now >= r.deadline {
                    return None;
                }
                let event = match r.events.try_recv() {
                    Ok(event) => event,
                    Err(TryRecvError::Empty) => return Some(()),
                    Err(TryRecvError::Disconnected) => return None,
                };
                if let Some(error) = event["error"].as_str() {
                    ws.pages[i].notice = Some(error.to_owned());
                    return None;
                }
                match r.phase {
                    Phase::Preparing if event["ready"].is_string() => {
                        r.send("live").ok()?;
                        r.phase = Phase::Starting;
                        r.deadline = now + Duration::from_secs(10);
                    }
                    Phase::Starting if event["listening"].is_string() => {
                        r.phase = Phase::Listening;
                        r.deadline = now + Duration::from_secs(115);
                    }
                    Phase::Listening => {
                        let Some(revision) = turn::finish_revision(&event)? else {
                            return Some(());
                        };
                        r.send(&format!("finish {revision}")).ok()?;
                        r.phase = Phase::Finishing;
                        r.deadline = now + Duration::from_secs(5);
                    }
                    // The helper can have emitted another tick while finish was in transit.
                    Phase::Finishing if event["tick"].is_string() => return Some(()),
                    Phase::Finishing => {
                        let spoken = event["text"].as_str()?.trim().to_owned();
                        if spoken.is_empty() {
                            return None;
                        }
                        self.stage = Stage::Waiting {
                            spoken: spoken.clone(),
                            deadline: now + Duration::from_secs(180),
                        };
                        if !ws.send_spoken(i, spoken, w, cx) {
                            return None;
                        }
                    }
                    _ => return None,
                }
            }
        }
        cx.notify();
        Some(())
    }
}

impl Workspace {
    // The first spoken turn creates a chat. Bind consent once to the ID
    // returned by that send, before the observer sees the new document.
    #[cfg(target_os = "macos")]
    pub(in crate::shell) fn bind_spoken_chat(&mut self, i: usize, cx: &App) {
        if let Some(live) = self.voice.live.as_mut()
            && live.anchor.page == i
            && live.anchor.chat.is_none()
            && matches!(live.stage, Stage::Waiting { .. })
            && self.nav.active() == live.tab
            && self.nav.current() == i
        {
            let mut created = Anchor::capture(i, &self.pages[i], cx);
            let id = created.chat.take();
            if created == live.anchor {
                live.anchor.chat = id;
            }
        }
    }

    fn live_context(&self, i: usize, cx: &App, waiting: bool) -> bool {
        let Some(d) = self.pages.get(i) else {
            return false;
        };
        self.nav.current() == i
            && self.client.is_some()
            && !self.searching
            && !self.account.showing
            && self.voice.recording.is_none()
            && self.voice.reading.is_none()
            && !d.archived
            && !d.deleted
            && !d.mutating
            && !d.editing
            && d.prompt.is_none()
            && d.notice.is_none()
            && d.options.files.is_empty()
            && d.options.context_refs.is_empty()
            && !d.options.research
            && d.editor.read(cx).value().is_empty()
            && d.session.as_ref().is_some_and(|s| {
                let blocked = d.permissions.needs_attention()
                    || s.proposal.is_some()
                    || s.error.is_some()
                    || (!waiting && s.partial.is_some());
                turn::session_allows(s.ready(), s.busy, waiting, blocked)
            })
    }

    pub(super) fn live_available(&self, i: usize, cx: &App) -> bool {
        self.voice.live.is_none() && self.live_context(i, cx, false)
    }

    pub(super) fn waveform(&self, i: usize, cx: &mut Context<Self>) -> Button {
        // Keep the controls in place when the first character enters a draft.
        let ready = self.live_available(i, cx);
        Button::new("live-voice")
            .small()
            .ghost()
            .icon(Glyph::AudioWaveform)
            .accessibility_label("Live Voice")
            .disabled(!ready)
            .tooltip(if ready {
                "Live Voice"
            } else {
                "Live Voice needs a connected, idle chat with an empty draft and no pending requests"
            })
            .on_click(cx.listener(move |this, _, w, cx| this.confirm_live(i, w, cx)))
    }

    pub(in crate::shell) fn live_voice_bar(
        &self,
        i: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let active = self.voice.live.as_ref().filter(|l| l.anchor.page == i);
        if active.is_none() && self.voice.paused != Some(i) {
            return div().hidden().into_any_element();
        }
        let status = active.map_or("Paused · use the waveform to restart", Live::status);
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .bg(rgb(SURFACE))
            .text_size(px(13.))
            .text_color(rgb(if active.is_some() { hig::RED } else { MUTED }))
            .child(
                Button::new("stop-live")
                    .small()
                    .ghost()
                    .icon(Glyph::Square)
                    .label("Stop")
                    .accessibility_label("Stop Live Voice")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.voice.live = None;
                        this.voice.paused = None;
                        cx.notify();
                    })),
            )
            .child(format!("Live Voice · {status}"))
            .into_any_element()
    }

    fn pause_live(&mut self, cx: &mut Context<Self>) {
        if let Some(live) = self.voice.live.take() {
            self.voice.paused = Some(live.anchor.page);
            cx.notify();
        }
    }

    fn confirm_live(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        if !w.is_window_active() || !self.live_available(i, cx) {
            return;
        }
        let token = Rc::new(());
        let d = &self.pages[i];
        self.voice.paused = None;
        self.voice.live = Some(Live {
            token: token.clone(),
            anchor: Anchor::capture(i, d, cx),
            tab: self.nav.active(),
            generation: d.generation,
            choices: d.options.clone(),
            messages: d.items.len(),
            tail: d.items.last().map(|m| m.id.clone()),
            stage: Stage::Confirming,
            focus_watch: None,
            _context: cx.observe_self(|this, cx| {
                if this.voice.live.as_ref().is_some_and(|l| !l.valid(this, cx)) {
                    this.pause_live(cx);
                }
            }),
        });
        cx.notify();
        let consent = w.prompt(
            PromptLevel::Info,
            "Record, transcribe and automatically send speech?",
            Some(concat!(
                "Live Voice records the microphone and transcribes speech on this Mac. ",
                "Each pause automatically sends the transcript to this chat without review. ",
                "Listening restarts after each reply until you stop or leave the chat."
            )),
            &["Cancel", "Start Live Voice and Auto-Send"],
            cx,
        );
        cx.spawn_in(w, async move |this, cx| {
            let confirmed = matches!(consent.await, Ok(1));
            let Ok(true) = this.update_in(cx, |this, w, cx| {
                if !this
                    .voice
                    .live
                    .as_ref()
                    .is_some_and(|l| Rc::ptr_eq(&token, &l.token))
                {
                    return false;
                }
                cx.notify();
                if !confirmed {
                    this.voice.live = None;
                    return false;
                }
                // The native sheet can take key-window focus. Only observe blur
                // once it has returned control to the confirmed chat.
                if !w.is_window_active() {
                    this.pause_live(cx);
                    return false;
                }
                w.focus(&this.focus, cx);
                if !this.live_current(w, cx) {
                    this.pause_live(cx);
                    return false;
                }
                let live = this.voice.live.as_mut().unwrap();
                live.focus_watch = Some([
                    cx.observe_window_activation(w, |this, w, cx| {
                        if !w.is_window_active() {
                            this.pause_live(cx);
                        }
                    }),
                    cx.on_blur(&this.focus, w, |this, _, cx| this.pause_live(cx)),
                ]);
                if live.start(&this.pages[i], cx).is_none() {
                    this.pause_live(cx);
                    return false;
                }
                true
            }) else {
                return;
            };
            // A stalled UI must not drain old microphone events into a send.
            let mut last_poll = Instant::now();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
                if !matches!(
                    this.update_in(cx, |this, w, cx| {
                        if !this
                            .voice
                            .live
                            .as_ref()
                            .is_some_and(|l| Rc::ptr_eq(&token, &l.token))
                        {
                            return false;
                        }
                        if last_poll.elapsed() > Duration::from_secs(1) || !this.live_current(w, cx)
                        {
                            this.pause_live(cx);
                            return false;
                        }
                        last_poll = Instant::now();
                        let mut live = this.voice.live.take().unwrap();
                        if live.advance(this, w, cx).is_none() {
                            this.voice.paused = Some(i);
                            cx.notify();
                            return false;
                        }
                        this.voice.live = Some(live);
                        true
                    }),
                    Ok(true)
                ) {
                    break;
                }
            }
        })
        .detach();
    }

    fn live_current(&self, w: &Window, cx: &App) -> bool {
        w.is_window_active()
            && self.focus.is_focused(w)
            && self.voice.live.as_ref().is_some_and(|l| l.valid(self, cx))
    }
}
