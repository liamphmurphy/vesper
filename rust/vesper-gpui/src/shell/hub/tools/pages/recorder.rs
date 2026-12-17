use super::*;
pub(super) mod playback;
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Recording {
    #[serde(skip)]
    protected: bool,
    #[serde(skip)]
    notes: String,
    #[serde(skip)]
    attach: Option<bool>,
    #[serde(skip)]
    bytes: Vec<u8>,
    #[serde(default)]
    levels: Vec<u8>,
    #[serde(default)]
    recorded_at: String,
    segments: Vec<Value>,
    combined: bool,
    #[serde(skip)]
    speakers: Vec<(String, Entity<InputState>)>,
    clusters: Vec<Value>,
    text: String,
    duration: i64,
    id: String,
}
fn recording_payload(notes: &str, attach: Option<bool>) -> Option<Value> {
    if !notes.trim().is_empty() && attach.is_none() {
        return None;
    }
    let title = jiff::Zoned::now()
        .strftime("Recording · %b %-d %H:%M")
        .to_string();
    let mut data = json!({"title":title,"status":"transcribing"});
    if attach == Some(true) {
        data["notes_md"] = json!(notes)
    }
    Some(data)
}

#[core::prelude::v1::test]
fn scratchpad_requires_consent() {
    assert!(recording_payload("private", None).is_none());
    for (text, consent) in [("", None), ("private", Some(false))] {
        assert!(
            recording_payload(text, consent)
                .unwrap()
                .get("notes_md")
                .is_none()
        );
    }
    assert_eq!(
        recording_payload("private", Some(true)).unwrap()["notes_md"],
        "private"
    );
}

#[core::prelude::v1::test]
fn older_takes_recover_without_meter_data_or_note_consent() {
    let audio:Recording=serde_json::from_value(json!({"segments":[],"combined":false,"clusters":[],"text":"local","duration":10000,"id":""})).unwrap();
    assert!(audio.levels.is_empty() && audio.recorded_at.is_empty());
    assert!(audio.notes.is_empty() && audio.attach.is_none());
}
impl Recording {
    #[cfg(target_os = "linux")]
    fn capture_linux(stop: std::sync::mpsc::Receiver<()>) -> Result<Option<Self>, &'static str> {
        use std::{
            io::Write,
            process::{Command, Stdio},
            time::{Duration, Instant},
        };
        // Capture through PipeWire's PulseAudio service. A private file lets the
        // encoder finalize a seekable container before the existing review step.
        let out = tempfile::Builder::new()
            .suffix(".m4a")
            .tempfile()
            .map_err(|_| "Cannot create a private recording.")?;
        let error = "Recording failed. Check PipeWire microphone permissions and FFmpeg.";
        let mut child = Command::new("ffmpeg")
            .args([
                "-v", "error", "-y", "-f", "pulse", "-i", "default", "-ac", "1", "-ar", "24000",
                "-c:a", "aac", "-b:a", "64k", "-t", "3600",
            ])
            .arg(out.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| error)?;
        let start = Instant::now();
        let mut stopping = None;
        let status = loop {
            if let Ok(Some(status)) = child.try_wait() {
                break status;
            }
            if let Some(deadline) = stopping {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(error);
                }
                std::thread::sleep(Duration::from_millis(80));
            } else if start.elapsed() >= Duration::from_secs(3600)
                || !matches!(
                    stop.recv_timeout(Duration::from_millis(100)),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                )
            {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(b"q");
                }
                stopping = Some(Instant::now() + Duration::from_secs(4));
            }
        };
        if !status.success() {
            return Err(error);
        }
        let bytes = std::fs::read(out.path()).map_err(|_| error)?;
        if bytes.len() < 1024 {
            return Err("No microphone audio captured.");
        }
        Ok(Some(Self {
            protected: false,
            levels: Vec::new(),
            recorded_at: String::new(),
            notes: String::new(),
            attach: None,
            bytes,
            clusters: vec![],
            segments: vec![],
            combined: false,
            speakers: vec![],
            duration: start.elapsed().as_millis() as i64,
            text: String::new(),
            id: String::new(),
        }))
    }
    #[cfg(target_os = "macos")]
    fn capture(tx: async_channel::Sender<String>) -> Result<Option<Self>, &'static str> {
        let path = std::env::current_exe()
            .map_err(|_| "Missing app bundle")?
            .with_file_name("VesperRecorder");
        use std::io::BufRead;
        let mut child = std::process::Command::new(path)
            .env_clear()
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|_| "Microphone capture requires the macOS 26 app bundle.")?;
        if let Some(err) = child.stderr.take() {
            std::thread::spawn(move || {
                for line in std::io::BufReader::new(err).lines().map_while(Result::ok) {
                    if let Some(raw) = line.strip_prefix("CAPTION ")
                        && let Ok(text) = serde_json::from_str(raw)
                    {
                        let _ = tx.try_send(text);
                    }
                }
            });
        }
        let out = child
            .wait_with_output()
            .map_err(|_| "Capture interrupted")?;
        if !out.status.success() {
            return Err("Recording failed. Check microphone access.");
        }
        if out.stdout.is_empty() {
            return Ok(None);
        }
        let line = out
            .stdout
            .iter()
            .position(|b| *b == b'\n')
            .ok_or("Invalid audio")?;
        let meta: Value =
            serde_json::from_slice(&out.stdout[..line]).map_err(|_| "Invalid audio metadata")?;
        let duration = field(&meta, "duration")
            .parse::<i64>()
            .map_err(|_| "Invalid duration")?;
        let bytes = out.stdout[line + 1..].to_vec();
        if bytes.is_empty() || duration < 1 {
            return Err("No audio captured");
        }
        Ok(Some(Self {
            protected: false,
            levels: array(&meta, "levels")
                .iter()
                .filter_map(|v| v.as_u64().map(|n| n.min(60) as u8))
                .collect(),
            recorded_at: String::new(),
            notes: string(&meta, "notes"),
            attach: None,
            bytes,
            clusters: array(&meta, "clusters").to_vec(),
            segments: array(&meta, "segments").to_vec(),
            combined: meta["combined"] == true,
            speakers: vec![],
            duration,
            text: string(&meta, "transcript"),
            id: String::new(),
        }))
    }
}
impl Workspace {
    fn start_capture(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.hub.tools.pages.capture || self.hub.tools.pages.pending_audio.is_some() {
            return;
        }
        self.hub.tools.pages.capture = true;
        #[cfg(target_os = "linux")]
        let stop = {
            let (tx, stop) = std::sync::mpsc::channel();
            self.hub.tools.pages.stop_capture = Some(tx);
            stop
        };
        #[cfg(target_os = "macos")]
        let tx = {
            let (tx, rx) = async_channel::bounded(4);
            let account = self.account.epoch;
            cx.spawn_in(w, async move |this, cx| {
                while let Ok(text) = rx.recv().await {
                    if this
                        .update_in(cx, |s, _, cx| {
                            if s.account.epoch == account && s.hub.tools.pages.capture {
                                s.hub.tools.pages.caption = text;
                                cx.notify()
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
            tx
        };
        let epoch = self.account.epoch;
        cx.spawn_in(w, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    #[cfg(target_os = "macos")]
                    {
                        Recording::capture(tx)
                    }
                    #[cfg(target_os = "linux")]
                    {
                        Recording::capture_linux(stop)
                    }
                })
                .await;
            let _ =
                this.update_in(cx, |s, w, cx| {
                    if s.account.epoch != epoch {
                        return;
                    }
                    #[cfg(target_os = "linux")]
                    {
                        s.hub.tools.pages.stop_capture = None;
                    }
                    s.hub.tools.pages.capture = false;
                    s.hub.tools.pages.caption.clear();
                    match result {
                        Ok(Some(mut audio)) => {
                            audio.recorded_at = jiff::Zoned::now()
                                .strftime("%b %-d at %-I:%M %p")
                                .to_string();
                            s.hub.tools.pages.review_speakers = false;
                            s.hub.tools.pages.confirm_discard = false;
                            for v in &audio.segments {
                                let name = field(v, "speaker");
                                if !name.is_empty()
                                    && !audio.speakers.iter().any(|(label, _)| label == name)
                                {
                                    audio
                                        .speakers
                                        .push((name.into(), input("Optional name", w, cx)));
                                }
                            }
                            s.hub.tools.pages.pending_audio = Some(audio);
                            s.persist_take(true)
                        }
                        Ok(None) => s.hub.notice = Some(
                            "No audio saved. Check microphone access if you did not discard it."
                                .into(),
                        ),
                        Err(e) => s.hub.notice = Some(e.into()),
                    }
                    cx.notify()
                });
        })
        .detach()
    }
    fn save_audio(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.hub.busy {
            return;
        }
        self.stop_playback();
        let Some(audio) = self.hub.tools.pages.pending_audio.as_ref() else {
            return;
        };
        if valid(&audio.id) {
            self.upload_audio(audio.id.clone(), w, cx);
            return;
        }
        let Some(data) = recording_payload(&audio.notes, audio.attach) else {
            return;
        };
        self.hub.busy = true;
        self.request(
            Method::POST,
            "/api/v1/recordings".into(),
            Some(data),
            w,
            cx,
            |s, result, w, cx| {
                s.hub.busy = false;
                if let Ok(v) = result
                    && valid(field(&v, "id"))
                {
                    s.upload_audio(string(&v, "id"), w, cx)
                } else {
                    s.hub.notice = Some(
                        "Could not create recording. Audio remains in memory until you quit."
                            .into(),
                    )
                }
            },
        )
    }
    fn upload_audio(&mut self, id: String, w: &mut Window, cx: &mut Cx) {
        let Some(audio) = &mut self.hub.tools.pages.pending_audio else {
            return;
        };
        let Some(client) = &self.client else { return };
        audio.id = id.clone();
        let epoch = self.account.epoch;
        let rx = client.recording_audio(id.clone(), Some(audio.bytes.clone()));
        self.persist_take(false);
        self.hub.busy = true;
        cx.spawn_in(w, async move |this, cx| {
            let result = rx.recv().await.unwrap_or(Err("Transfer interrupted"));
            let _ = this.update_in(cx, |s, w, cx| {
                if epoch != s.account.epoch {
                    return;
                }
                if let Err(e) = result {
                    s.hub.busy = false;
                    s.hub.notice = Some(e.into());
                    cx.notify();
                    return;
                }
                let Some(audio) = s.hub.tools.pages.pending_audio.as_ref() else {
                    s.hub.busy = false;
                    return;
                };
                let duration = audio.duration;
                if audio.text.trim().is_empty() {
                    s.finish_audio(id, duration, w, cx);
                    return;
                }
                let mut turns = audio.segments.clone();
                if turns.is_empty(){
                    turns.push(json!({"id":"mic","start_ms":0,"end_ms":duration,"speaker":"Microphone","text":audio.text}));
                }
                for turn in &mut turns {
                    if let Some((_,editor))=audio.speakers.iter().find(|(channel,_)| *channel==field(turn,"speaker")){
                        let name=editor.read(cx).value();
                        if !name.trim().is_empty() {turn["speaker"]=json!(name.trim())}
                    }
                }
                let segments=json!({"replace":true,"segments":turns});
                s.request(Method::POST, format!("/api/v1/recordings/{id}/segments"), Some(segments), w, cx, move |s, v, w, cx| {
                    if v.is_ok() {
                        s.finish_audio(id, duration, w, cx)
                    } else {
                        s.hub.busy = false;
                        s.hub.notice = Some("Audio uploaded. Retry to save the transcript.".into())
                    }
                })
            });
        })
        .detach()
    }
    fn finish_audio(&mut self, id: String, duration: i64, w: &mut Window, cx: &mut Cx) {
        self.request(
            Method::PATCH,
            format!("/api/v1/recordings/{id}"),
            Some(json!({"status":"ready","duration_ms":duration,"ended_at":jiff::Timestamp::now().to_string()})),
            w,
            cx,
            move |s, v, w, cx| {
                s.hub.busy = false;
                if v.is_ok() {
                    s.erase_take();if let Some(audio)=s.hub.tools.pages.pending_audio.take(){
                        let mut clusters=audio.clusters;
                        for c in &mut clusters{
                            if let Some((_,input))=audio.speakers.iter().find(|(k,_)|c["cluster_label"]==*k){
                                let name=input.read(cx).value().to_string();
                                if !name.trim().is_empty(){c["cluster_label"]=json!(name.trim())}
                            }
                        }
                        s.hub.tools.pages.recent_voices=Some((id.clone(),clusters));
                    }
                    if s.route() == Some(Route::Page(Recorder)) {
                        s.open_page(Recorder, &id, w, cx)
                    }
                } else {
                    s.hub.notice = Some("Retry to finish saving this recording.".into())
                }
            },
        )
    }
    pub(in crate::shell) fn stop_playback(&mut self) {
        self.hub.tools.pages.playback = None;
    }
    pub(in crate::shell::hub::tools) fn meeting_form(
        &mut self,
        name: &str,
        event: &str,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let event = event.to_string();
        self.form(
            "Meeting notes",
            "Create",
            vec![item("Title", name), area("Notes", "")],
            w,
            cx,
            move |s, f, w, cx| {
                let mut data =
                    json!({"title":required(&f["Title"])?,"notes_md":f["Notes"],"status":"ready"});
                if valid(&event) {
                    data["calendar_event_id"] = json!(event)
                }
                s.hub_write(Method::POST, "recordings".into(), Some(data), w, cx);
                Ok(())
            },
        )
    }
    pub(super) fn record_page(&self, cx: &Cx) -> Div {
        let id = self.selected(Recorder);
        let pages = &self.hub.tools.pages;
        let mut d = stack().gap_3();
        if id.is_empty() && pages.pending_audio.is_none() {
            d = d.child(
                row()
                    .flex_wrap()
                    .child(link(
                        "find-words",
                        "Search transcripts…",
                        cx,
                        Self::find_words,
                    ))
                    .child(link("voiceprints", "Saved voices…", cx, Self::saved_voices))
                    .when(pages.capture, |r| {
                        r.child(link(
                            "live-context",
                            "Recall during recording…",
                            cx,
                            |s, w, cx| s.meeting_recall(None, w, cx),
                        ))
                    }),
            );
            if pages.capture && !pages.caption.is_empty() {
                d = d.child(
                    card()
                        .child(muted("Live microphone · on device"))
                        .child(label(pages.caption.clone())),
                )
            }
            let record=card().gap_3().w_full().max_w(px(560.))
            .child(label("New recording"))
            .when(cfg!(target_os="macos"),|d|d.child(link("speaker-setup","Check or install speaker models…",cx,|s,w,cx|{
                cx.spawn_in(w,async move|this,cx|{
                    let ok=cx.background_executor().spawn(async{
                        std::env::current_exe().ok().and_then(|p|std::process::Command::new(p.with_file_name("VesperRecorder")).arg("--models").env_clear().status().ok()).is_some_and(|s|s.success())
                    }).await;
                    if !ok{let _=this.update_in(cx,|s,_,cx|{s.hub.notice=Some("Open the macOS 26 bundle to configure speaker models.".into());cx.notify()});}
                }).detach();let _=s;
            }).disabled(pages.capture||!cfg!(target_os="macos")))
            .child(muted("Microphone   ·   Optional system audio on macOS 26"))
            .child(muted("Transcription runs on this Mac when speech recognition is available. Review the recording before saving it to your server."))
            )
            .when(cfg!(target_os="linux"),|d|d.child(muted("Microphone via PipeWire · up to one hour. Review before saving to the server.")))
            .map(|d|{
                #[cfg(target_os="linux")]
                if pages.capture{
                    return d.child(link("stop-recording","Stop recording",cx,|s,_,_|{
                        if let Some(stop)=s.hub.tools.pages.stop_capture.take(){let _=stop.send(());}
                    }).primary());
                }
                d.child(link("capture",if pages.capture{"Recording or transcribing…"}else{"Start recording…"},cx,Self::start_capture).primary().w_full().disabled(self.client.is_none()||pages.capture))})
            .child(link("notes","Create meeting notes without audio…",cx,|s,w,cx|s.meeting_form("","",w,cx)));
            d = d
                .child(stack().items_center().py_5().child(record))
                .child(heading("Recordings"));
        }
        if id.is_empty()
            && let Some(audio) = &pages.pending_audio
        {
            let has_notes = !audio.notes.trim().is_empty();
            let mut controls = row().flex_wrap();
            if pages.confirm_discard {
                controls = controls
                    .child(link("keep", "Keep recording", cx, |s, _, cx| {
                        s.hub.tools.pages.confirm_discard = false;
                        cx.notify()
                    }))
                    .child(
                        link(
                            "discard",
                            "Discard local audio permanently",
                            cx,
                            |s, _, cx| {
                                if !s.hub.busy {
                                    s.stop_playback();
                                    s.erase_take();
                                    s.hub.tools.pages.pending_audio = None;
                                    s.hub.tools.pages.confirm_discard = false;
                                    cx.notify()
                                }
                            },
                        )
                        .disabled(self.hub.busy)
                        .text_color(rgb(RED)),
                    );
            } else {
                controls = controls
                    .child(
                        link("discard-prompt", "Discard take…", cx, |s, _, cx| {
                            s.hub.tools.pages.confirm_discard = true;
                            cx.notify()
                        })
                        .disabled(self.hub.busy)
                        .text_color(rgb(RED)),
                    )
                    .child(
                        link("upload", "Save to server", cx, Self::save_audio)
                            .primary()
                            .min_w(px(164.))
                            .disabled(
                                self.hub.busy
                                    || (has_notes && audio.attach.is_none() && !valid(&audio.id)),
                            ),
                    );
            }
            let local = !valid(&audio.id);
            let source = if audio.combined {
                "Microphone and system audio"
            } else {
                "Microphone"
            };
            let when = if audio.recorded_at.is_empty() {
                String::new()
            } else {
                format!("{} · ", audio.recorded_at)
            };
            let header = row()
                .flex_wrap()
                .justify_between()
                .child(
                    stack()
                        .gap_1()
                        .child(title_text("Review recording"))
                        .child(meta(format!(
                            "{when}{source} · {} min {} sec",
                            audio.duration / 60000,
                            audio.duration / 1000 % 60
                        ))),
                )
                .child(
                    label(if !local {
                        "Upload incomplete"
                    } else if self.hub.busy {
                        "Saving…"
                    } else if cfg!(target_os = "macos") {
                        "Only on this Mac"
                    } else {
                        "Only on this computer"
                    })
                    .text_sm()
                    .text_color(rgb(GOLD)),
                );
            let transcript = stack()
                .gap_3()
                .flex_1()
                .child(
                    row()
                        .flex_wrap()
                        .child(section_title("Transcript"))
                        .child(meta("On-device transcription"))
                        .child(div().flex_1())
                        .when(!audio.speakers.is_empty(), |r| {
                            r.child(
                                link(
                                    "edit-speakers",
                                    if pages.review_speakers {
                                        "Done"
                                    } else {
                                        "Edit speakers…"
                                    },
                                    cx,
                                    |s, _, _| s.hub.tools.pages.review_speakers ^= true,
                                )
                                .bg(rgb(SURFACE)),
                            )
                        }),
                )
                .when(pages.review_speakers, |v| {
                    v.children(audio.speakers.iter().map(|(channel, input)| {
                        row().child(label(format!("{channel} speaker"))).child(
                            Input::new(input)
                                .aria_label(format!("{channel} speaker"))
                                .disabled(self.hub.busy),
                        )
                    }))
                })
                .child(self.preview_bar(audio, cx))
                .when(audio.segments.is_empty(), |v| {
                    v.child(meta("No local transcript available."))
                })
                .child(
                    stack()
                        .id("speaker-review")
                        .max_h(px(318.))
                        .overflow_y_scroll()
                        .when_some(pages.playback.as_ref(), |v, p| v.track_scroll(&p.scroll))
                        .children(audio.segments.iter().enumerate().map(|(i, t)| {
                            let ms = n(t, "start_ms");
                            let active = pages.playback.as_ref().and_then(|p| p.active) == Some(i);
                            let key = field(t, "speaker");
                            let name = audio
                                .speakers
                                .iter()
                                .find(|(label, _)| label == key)
                                .map(|(_, input)| input.read(cx).value().to_string())
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or_else(|| key.to_owned());
                            row()
                                .items_start()
                                .flex_none()
                                .rounded(px(9.))
                                .p_2()
                                .when(active, |r| {
                                    r.bg(rgb(hig::SELECTED))
                                        .border_l_2()
                                        .border_color(rgb(BLUE))
                                })
                                .child(
                                    link(
                                        ("seek-segment", i),
                                        playback::clock(ms),
                                        cx,
                                        move |s, w, cx| s.play_recording(String::new(), ms, w, cx),
                                    )
                                    .text_color(rgb(BLUE)),
                                )
                                .child(
                                    stack()
                                        .gap_1()
                                        .flex_1()
                                        .child(label(name).text_sm())
                                        .child(string(t, "text")),
                                )
                        })),
                );
            let scratch=inspector().when(self.roomy(cx),|v|v.w(relative(0.35)).flex_none())
                .child(section_title("Private scratchpad"))
                .when(!has_notes,|v|v.child(meta("No private notes for this take.")))
                .when(has_notes,|v|v.child(meta(if !local && audio.attach==Some(true){"Notes were attached when the recording was created."}else{"These notes are held in memory only."}))
                    .child(panel().bg(rgb(BG)).p_3().child(stack().id("notes-review").min_h(px(84.)).max_h(px(155.)).overflow_y_scroll().child(audio.notes.clone())))
                    .when(local,|v|v.child(section_title("When you save")).child(meta("Choose what happens to your notes."))
                        .children([(true,"Attach notes to this recording"),(false,"Discard notes after saving")].into_iter().map(|(attach,name)|{
                            let selected=audio.attach==Some(attach);
                            link(name,format!("{}   {name}",if selected{"◉"}else{"○"}),cx,move|s,_,_|{
                                if let Some(a)=&mut s.hub.tools.pages.pending_audio{a.attach=Some(attach)}
                            }).disabled(self.hub.busy).text_color(rgb(if selected{BLUE}else{TEXT})).justify_start()
                        }))))
                .child(rule()).child(meta(if audio.protected{"An encrypted recovery copy protects the audio on this device. It excludes notes."}else{"Audio is in memory only. Save before closing."}));
            let content = if self.roomy(cx) {
                row().items_start().gap_5()
            } else {
                stack().gap_4()
            };
            let mut summary = stack()
                .gap_1()
                .child(label("Upload audio and transcript to your server.").text_sm());
            if has_notes && local {
                summary = summary.child(
                    meta(match audio.attach {
                        Some(true) => "Private notes will be uploaded with the recording.",
                        Some(false) => "Private notes will be discarded after a successful upload.",
                        None => "Choose whether to attach your notes before saving.",
                    })
                    .text_color(rgb(GOLD)),
                );
            }
            return d
                .child(header)
                .child(rule())
                .child(content.child(transcript).child(scratch))
                .child(rule())
                .child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .child(summary)
                        .child(controls),
                );
        }
        if id.is_empty() {
            return d.child(self.index_cards(Recorder, cx));
        }
        let v = self.hub.data("Recording");
        if v["id"] != id {
            return d.child(muted("Loading recording…"));
        }
        let path = format!("recordings/{id}");
        let items = v.clone();
        let edit = path.clone();
        let fields = [
            string(v, "title"),
            string(v, "notes_md"),
            string(v, "summary_md"),
        ];
        d = d.child(
            row()
                .child(heading(title(v)))
                .child(status(field(v, "status"))),
        );
        d = d.child(self.playback_bar(id, n(v, "audio_size") > 0, cx));
        d = d.child(
            row()
                .flex_wrap()

                .child(link("edit", "Edit notes…", cx, move |s, w, cx| {
                    let edit = edit.clone();
                    s.form(
                        "Meeting",
                        "Save",
                        vec![item("Title", fields[0].clone()), area("Notes", fields[1].clone()), area("Summary", fields[2].clone())],
                        w,
                        cx,
                        move |s, f, w, cx| {
                            let data = json!({"title":required(&f["Title"])?,"notes_md":f["Notes"],"summary_md":f["Summary"]});
                            s.hub_write(Method::PATCH, edit.clone(), Some(data), w, cx);
                            Ok(())
                        },
                    )
                }))
                .child(link("edit-tasks","Edit commitments…",cx, move|s,w,cx|s.edit_commitments(items.clone(),w,cx)))
                .child(change(
                    "commitments",
                    "Find commitments…",
                    cx,
                    "Extract commitments without creating reminders?".into(),
                    Method::POST,
                    format!("{path}/extract-commitments"),
                    Some(json!({"create_reminders":false})),
                ))
                .child(change("export", "Export…", cx, "Export this recording to Knowledge?".into(), Method::POST, format!("{path}/export-knowledge"), Some(json!({}))))
                .child(clear("delete", path, v, cx)),
        );
        let meeting = v.clone();
        let context = id.to_string();
        let speakers = id.to_string();
        d = d.child(
            row()
                .flex_wrap()
                .child(link("recall", "Recall…", cx, move |s, w, cx| {
                    s.meeting_recall(Some(context.clone()), w, cx)
                }))
                .child(link("speakers", "Speakers…", cx, move |s, w, cx| {
                    s.speaker_review(&speakers, w, cx)
                }))
                .child(link("fuse", "Export meeting…", cx, move |s, w, cx| {
                    s.fuse_preview(meeting.clone(), w, cx)
                })),
        );
        let mut transcript = stack().gap_2();
        for (i, t) in array(v, "segments").iter().enumerate() {
            let ms = n(t, "start_ms").max(0);
            let key = id.to_owned();
            let active = pages.playback.as_ref().is_some_and(|s| s.active == Some(i));
            transcript = transcript.child(
                row()
                    .when(active, |r| {
                        r.bg(rgb(hig::ORANGE).opacity(0.14)).rounded_md()
                    })
                    .items_start()
                    .child(
                        link(
                            ("seek", i),
                            format!("{}:{:02}", ms / 60000, ms / 1000 % 60),
                            cx,
                            move |s, w, cx| s.play_recording(key.clone(), ms, w, cx),
                        )
                        .disabled(n(v, "audio_size") == 0),
                    )
                    .child(label(string(t, "speaker")))
                    .child(lines_view(string(t, "text")).flex_1()),
            );
        }
        let transcript = if let Some(session) = &pages.playback {
            transcript
                .id("playing-transcript")
                .max_h(px(340.))
                .overflow_y_scroll()
                .track_scroll(&session.scroll)
                .into_any_element()
        } else {
            transcript.into_any_element()
        };
        d = d.child(transcript);
        for (heading, key) in [
            ("Notes", "notes_md"),
            ("Summary", "summary_md"),
            ("Transcript", "transcript_text"),
        ] {
            if !field(v, key).is_empty()
                && (key != "transcript_text" || array(v, "segments").is_empty())
            {
                d = d.child(
                    card()
                        .child(label(heading))
                        .child(lines_view(string(v, key))),
                )
            }
        }
        for (i, a) in array(v, "action_items").iter().enumerate() {
            let text = string(a, "text");
            let key = if !field(a, "id").is_empty() {
                string(a, "id")
            } else {
                format!("item-{i}")
            };
            let marker = format!("[Meeting {id}/{key}]");
            let reminders = self.hub.rows("Meeting reminders", "reminders");
            let created = reminders
                .iter()
                .any(|r| field(r, "notes").contains(&marker));
            let pending = self.hub.pending.contains_key("Meeting reminders")
                || self.hub.data("Meeting reminders").is_null()
                || self.hub.failed.contains(&"Meeting reminders");
            let details = json!({"title":text,"due_at":a["due_at"],"notes":format!("{} · {}",title(v),field(a,"owner")),"meeting_ref":marker});
            let evidence = field(v, "transcript_text")
                .lines()
                .find(|line| !text.is_empty() && line.to_lowercase().contains(&text.to_lowercase()))
                .map(|line| line.chars().take(350).collect::<String>());
            d = d.child(
                card()
                    .child(label(text))
                    .when_some(evidence, |c, line| {
                        c.child(muted(format!("Transcript · {line}")))
                    })
                    .child(muted(format!(
                        "{}   {}",
                        field(a, "owner"),
                        field(a, "due_at")
                    )))
                    .child(
                        link(
                            ("review-reminder", i),
                            if created {
                                "Reminder created"
                            } else {
                                "Review reminder…"
                            },
                            cx,
                            move |s, w, cx| s.event_form(details.clone(), true, w, cx),
                        )
                        .disabled(created || pending || a["done"] == true || self.hub.busy),
                    ),
            );
        }
        d
    }
}

#[cfg(feature = "snapshots")]
impl Workspace {
    pub(in crate::shell::hub::tools) fn save_test_audio(&mut self, w: &mut Window, cx: &mut Cx) {
        // Only demo.py's temporary account. Exercise blob transfer and transcript
        // writes without asking for device access or invoking the microphone helper.
        self.hub.tools.pages.pending_audio = Some(Recording {
            protected: false,
            levels: Vec::new(),
            recorded_at: String::new(),
            notes: String::new(),
            attach: None,
            segments: vec![
                json!({"id":"one","start_ms":0,"end_ms":450,"text":"Test transcript","speaker":"Microphone"}),
                json!({"id":"two","start_ms":500,"end_ms":950,"text":"Another voice","speaker":"System"}),
            ],
            clusters: vec![],
            combined: false,
            speakers: vec![],
            bytes: b"synthetic audio transfer fixture".to_vec(),
            text: "Test transcript".into(),
            duration: 1000,
            id: String::new(),
        });
        self.save_audio(w, cx)
    }
}
impl Workspace {
    pub(super) fn find_words(&mut self, w: &mut Window, cx: &mut Cx) {
        let sh = Sheet::new(
            "Search transcripts",
            "Find a spoken phrase across your recordings.",
        )
        .line("Phrase", "", w, cx)
        .action("Search", |s, f, w, cx| {
            let q = url::form_urlencoded::byte_serialize(required(&f[0])?.as_bytes())
                .collect::<String>();
            s.sheet_request(
                Method::GET,
                format!("/api/v1/recordings/search?q={q}"),
                None,
                w,
                cx,
                |s, v, w, cx| {
                    let hits = array(&v, "hits");
                    let mut sh =
                        Sheet::new("Transcript matches", format!("{} passages", hits.len()));
                    if !hits.is_empty() {
                        let results = hits.to_vec();
                        sh = sh
                            .choices(
                                "Matches",
                                hits.iter()
                                    .enumerate()
                                    .map(|(i, t)| {
                                        (
                                            i.to_string(),
                                            format!(
                                                "{} · {}s · {}",
                                                title(t),
                                                n(&t["segment"], "start_ms") / 1000,
                                                field(t, "snippet")
                                            ),
                                        )
                                    })
                                    .collect(),
                                vec![],
                                false,
                            )
                            .action("Open passage", move |s, f, w, cx| {
                                let hit = f[0]
                                    .parse::<usize>()
                                    .ok()
                                    .and_then(|i| results.get(i))
                                    .ok_or("Choose a passage.")?;
                                let id = string(hit, "recording_id");
                                s.close_sheet(cx);
                                s.open_page(Recorder, &id, w, cx);
                                if hit["segment"].is_object() {
                                    s.play_recording(
                                        id,
                                        n(&hit["segment"], "start_ms").max(0),
                                        w,
                                        cx,
                                    )
                                }
                                Ok(())
                            });
                    }
                    s.show_sheet(sh, w, cx)
                },
            );
            Ok(())
        });
        self.show_sheet(sh, w, cx)
    }
    pub(super) fn saved_voices(&mut self, w: &mut Window, cx: &mut Cx) {
        self.inspect_resource(
            "Saved voices",
            "/api/v1/recordings/voiceprints".into(),
            w,
            cx,
            |s, v, w, cx| {
                let voices = array(&v, "voiceprints");
                let mut sh = Sheet::new(
                    "Saved voices",
                    format!(
                        "{} voiceprints. Deleting one leaves existing transcripts unchanged.",
                        voices.len()
                    ),
                );
                if !voices.is_empty() {
                    let voices = voices.to_vec();
                    sh = sh
                        .choices(
                            "Voiceprints",
                            voices
                                .iter()
                                .map(|v| (string(v, "id"), string(v, "speaker_name")))
                                .collect(),
                            vec![],
                            false,
                        )
                        .action("Delete…", move |s, f, w, cx| {
                            let id = required(&f[0])?.to_owned();
                            let voice = voices
                                .iter()
                                .find(|v| v["id"] == id)
                                .ok_or("Choose a saved voice.")?;
                            let sh = Sheet::new(
                                format!(
                                    "Delete the voiceprint for “{}”?",
                                    field(voice, "speaker_name")
                                ),
                                "Future recordings will no longer match this voice.",
                            )
                            .action(
                                "Delete voiceprint",
                                move |s, _, w, cx| {
                                    s.sheet_request(
                                        Method::DELETE,
                                        format!("/api/v1/recordings/voiceprints/{id}"),
                                        None,
                                        w,
                                        cx,
                                        |s, _, w, cx| s.saved_voices(w, cx),
                                    );
                                    Ok(())
                                },
                            );
                            s.show_sheet(sh, w, cx);
                            Ok(())
                        });
                }
                s.show_sheet(sh, w, cx)
            },
        )
    }
    fn speaker_review(&mut self, id: &str, w: &mut Window, cx: &mut Cx) {
        let rec = self.hub.data("Recording");
        let mut names = std::collections::BTreeSet::new();
        for seg in array(rec, "segments") {
            names.insert(string(seg, "speaker"));
        }
        let path = format!("/api/v1/recordings/{id}");
        let rename = path.clone();
        let mut sh=Sheet::new("Speakers","Renaming corrects this transcript only. Voice matching requires the local speaker models at capture time.")
            .choices("Speaker",names.into_iter().map(|n|(n.clone(),n)).collect(),vec![],false)
            .line("Correct name","",w,cx)
            .action("Rename",move|s,f,w,cx|{
                let data=json!({"speaker_rename":{"from":required(&f[0])?,"to":required(&f[1])?}});
                s.sheet_request(Method::PATCH,rename.clone(),Some(data),w,cx,|s,_,w,cx|{s.close_sheet(cx);s.refresh_hub(w,cx)});Ok(())
            });
        if let Some((_, voices)) = self
            .hub
            .tools
            .pages
            .recent_voices
            .as_ref()
            .filter(|(key, a)| key == id && !a.is_empty())
        {
            let voices = voices.clone();
            sh=sh.action("Match or save voice…",move|s,f,w,cx|{
                let voice=voices.iter().find(|c|c["cluster_label"]==f[0]).ok_or("Select a locally detected speaker.")?.clone();
                let name=f[1].trim().to_string();let path=path.clone();
                let sh=Sheet::new("Share one voice embedding?",format!("Send the selected voice embedding to your server for matching. Saving a voiceprint also requires a name. Selected speaker · {}",f[0]))
                .pick("Retention",&["Match only","Save voiceprint"],"Match only")
                .action("Send selected embedding",move|s,f,w,cx|{
                    let mut c=voice.clone();let save=f[0]=="Save voiceprint";
                    if save{c["explicit_name"]=json!(required(&name)?)}c["save_voiceprint"]=json!(save);
                    let data=json!({"clusters":[c],"attendee_hints":[],"threshold":0.75});
                    s.sheet_request(Method::POST,format!("{path}/match-speakers"),Some(data),w,cx,|s,v,w,cx|{
                        let result=array(&v,"matches").iter().map(|v|format!("{} · {}",field(v,"speaker_name"),field(v,"source"))).collect::<Vec<_>>().join("\n");
                        s.refresh_hub(w,cx);s.result_sheet("Speaker match",&result,w,cx)
                    });Ok(())
                });s.show_sheet(sh,w,cx);Ok(())
            });
        }
        self.show_sheet(sh, w, cx)
    }
    fn meeting_recall(&mut self, id: Option<String>, w: &mut Window, cx: &mut Cx) {
        let detail = if id.is_some() {
            "Recall sources and save the results with this meeting."
        } else {
            "Search Knowledge while recording. Only the entered query goes to the server. The local audio and scratchpad stay private."
        };
        let sh = Sheet::new("Meeting recall", detail)
            .area(
                "Review query before sharing",
                if id.is_none() {
                    self.hub.tools.pages.caption.clone()
                } else {
                    String::new()
                },
                w,
                cx,
            )
            .action("Send query", move |s, f, w, cx| {
                let query = required(&f[0])?;
                if let Some(id) = &id {
                    s.sheet_request(
                        Method::POST,
                        format!("/api/v1/recordings/{id}/copilot-context"),
                        Some(json!({"query":query,"limit":6})),
                        w,
                        cx,
                        |s, v, w, cx| s.meeting_hints(array(&v, "hints"), w, cx),
                    )
                } else {
                    let q =
                        url::form_urlencoded::byte_serialize(query.as_bytes()).collect::<String>();
                    s.sheet_request(
                        Method::GET,
                        format!("/api/v1/search/workspace?q={q}&limit=6"),
                        None,
                        w,
                        cx,
                        |s, v, w, cx| s.meeting_hints(array(&v, "results"), w, cx),
                    )
                }
                Ok(())
            });
        self.show_sheet(sh, w, cx)
    }
    fn meeting_hints(&mut self, hints: &[Value], w: &mut Window, cx: &mut Cx) {
        let mut sh = Sheet::new(
            "Related context",
            if hints.is_empty() {
                "No matches."
            } else {
                "Open a result to inspect its source."
            },
        );
        for h in hints.iter().take(6) {
            let id = initial(h, "source_id", field(h, "id"));
            let kind = initial(h, "source_kind", "page");
            let name = title(h);
            sh = sh.area(
                &name,
                format!("{}\n{}", field(h, "snippet"), field(h, "citation")),
                w,
                cx,
            );
            if valid(&id)
                && matches!(
                    kind.as_str(),
                    "recording" | "page" | "calendar" | "mail" | "chat"
                )
            {
                sh = sh.action(format!("Open {name}"), move |s, _, w, cx| {
                    s.close_sheet(cx);
                    match kind.as_str() {
                        "recording" => s.open_page(Recorder, &id, w, cx),
                        "page" => s.open_note(id.clone(), w, cx),
                        "calendar" => s.open_page(Calendar, &id, w, cx),
                        _ => s.hub_open(&format!("/{kind}/{id}"), w, cx),
                    }
                    Ok(())
                });
            }
        }
        self.show_sheet(sh, w, cx)
    }
    fn fuse_preview(&mut self, v: Value, w: &mut Window, cx: &mut Cx) {
        let items = array(&v, "action_items")
            .iter()
            .filter(|a| a["done"] != true)
            .map(|a| format!("• {}", field(a, "text")))
            .collect::<Vec<_>>()
            .join("\n");
        let title = title(&v)
            .replace(['[', ']', '#', '^'], "")
            .replace(['|', '/', '\\'], "-");
        let default = format!(
            "Meetings/{} {}",
            field(&v, "started_at").get(..10).unwrap_or("Meeting"),
            title
        );
        let existing = field(&v, "knowledge_page_path");
        let path = if existing.is_empty() {
            &default
        } else {
            existing
        };
        let sh=Sheet::new("Export meeting",format!("Combine notes, transcript and context. A changed Knowledge page is protected. Enter a different page path to create a copy.\n\nOpen reminders\n{}",if items.is_empty(){"None"}else{&items}))
            .line("Full Knowledge path · folder/page",path,w,cx).pick("Reminders",&["Leave unchanged","Sync action items"],"Leave unchanged")
            .action("Export",move|s,f,w,cx|{
                let target=required(&f[0])?;
                if !target.trim_matches('/').contains('/') {return Err("Include a folder and page name.".into())}
                let data=json!({"target_path":target,"sync_reminders":f[1]=="Sync action items"});
                s.sheet_request(Method::POST,format!("/api/v1/recordings/{}/fuse-export",field(&v,"id")),Some(data),w,cx,|s,r,w,cx|{s.refresh_hub(w,cx);s.result_sheet("Meeting exported",&format!("{} · {} new reminders",field(&r,"path"),array(&r,"reminders_created").len()),w,cx)});Ok(())
            });
        self.show_sheet(sh, w, cx)
    }
}

const CHUNK: usize = 8 * 1024 * 1024;
impl Workspace {
    fn edit_commitments(&mut self, v: Value, w: &mut Window, cx: &mut Cx) {
        let mut sh = Sheet::new(
            "Meeting commitments",
            "Completed items stay in the meeting and are skipped during reminder sync.",
        );
        let old = array(&v, "action_items").to_vec();
        for a in &old {
            sh = sh.pick(
                field(a, "text"),
                &["Open", "Done"],
                if a["done"] == true { "Done" } else { "Open" },
            )
        }
        sh = sh
            .line("New commitment", "", w, cx)
            .line("Owner", "", w, cx);
        self.show_sheet(
            sh.action("Save", move |s, f, w, cx| {
                let mut items = old.clone();
                for (a, x) in items.iter_mut().zip(f) {
                    a["done"] = json!(x == "Done")
                }
                if !f[items.len()].trim().is_empty() {
                    items.push(json!({"text":f[items.len()],"owner":f[items.len()+1],"done":false}))
                }
                s.sheet_request(
                    Method::PATCH,
                    format!("/api/v1/recordings/{}", field(&v, "id")),
                    Some(json!({"action_items":items})),
                    w,
                    cx,
                    |s, _, w, cx| {
                        s.close_sheet(cx);
                        s.refresh_hub(w, cx)
                    },
                );
                Ok(())
            }),
            w,
            cx,
        )
    }
    pub(in crate::shell) fn recording_safe_to_close(&mut self, cx: &mut Cx) -> bool {
        let pages = &self.hub.tools.pages;
        if pages.capture {
            self.desktop.warning = Some("Finish recording and transcription before closing.");
        } else if pages
            .pending_audio
            .as_ref()
            .is_some_and(|a| !a.protected || !a.notes.trim().is_empty())
        {
            self.desktop.warning = Some(
                "Save or discard your recording in Recorder first. Private notes stay in memory.",
            );
        } else {
            return true;
        }
        cx.notify();
        false
    }
    fn persist_take(&mut self, write_bytes: bool) {
        let (Some(store), Some(scope), Some(audio)) = (
            &self.desktop.store,
            &self.desktop.scope,
            &self.hub.tools.pages.pending_audio,
        ) else {
            return;
        };
        let save = || -> Result<(), &'static str> {
            if write_bytes {
                for (i, b) in audio.bytes.chunks(CHUNK).enumerate() {
                    store.write(&format!("{scope}/take/{i}"), b.to_vec())?
                }
            }
            store.write(
                &format!("{scope}/take"),
                serde_json::to_vec(&(audio.bytes.len(), audio))
                    .map_err(|_| "Could not encode recording")?,
            )
        };
        let protected = save().is_ok() && (write_bytes || audio.protected);
        self.hub
            .tools
            .pages
            .pending_audio
            .as_mut()
            .unwrap()
            .protected = protected;
        if !protected {
            self.desktop.warning =
                Some("Local recovery unavailable. Save your recording before closing.")
        }
    }
    fn erase_take(&self) {
        if let (Some(store), Some(scope), Some(audio)) = (
            &self.desktop.store,
            &self.desktop.scope,
            &self.hub.tools.pages.pending_audio,
        ) {
            store.remove(&format!("{scope}/take"));
            for i in 0..audio.bytes.len().div_ceil(CHUNK) {
                store.remove(&format!("{scope}/take/{i}"))
            }
        }
    }
    pub(in crate::shell) fn restore_take(&mut self, scope: &str, w: &mut Window, cx: &mut Cx) {
        let Some(store) = &self.desktop.store else {
            return;
        };
        let Ok(Some(meta)) = store.read(&format!("{scope}/take")) else {
            return;
        };
        let Ok((size, mut audio)) = serde_json::from_slice::<(usize, Recording)>(&meta) else {
            return;
        };
        for i in 0..size.div_ceil(CHUNK) {
            let Ok(Some(b)) = store.read(&format!("{scope}/take/{i}")) else {
                return;
            };
            audio.bytes.extend_from_slice(&b)
        }
        if size != audio.bytes.len() {
            return;
        }
        for turn in &audio.segments {
            let name = field(turn, "speaker");
            if !name.is_empty() && !audio.speakers.iter().any(|(n, _)| n == name) {
                audio
                    .speakers
                    .push((name.into(), input("Optional name", w, cx)))
            }
        }
        audio.protected = true;
        self.hub.tools.pages.pending_audio = Some(audio);
        self.desktop.warning =
            Some("Recovered a private recording. Open Recorder to save or discard it.");
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn interrupted_take_stays_in_account_without_scratchpad_or_consent(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    cx.open_window(size(px(960.), px(720.)), |w, cx| {
        let view = cx.new(|cx| Workspace::new(w, cx));
        let dir = std::env::temp_dir().join(format!(
            "vesper-take-{}",
            jiff::Timestamp::now().as_nanosecond()
        ));
        std::fs::create_dir(&dir).unwrap();
        view.update(cx, |s, cx| {
            s.desktop.store = Some(crate::desktop::Store::new(dir.clone(), [84; 32]).unwrap());
            s.desktop.scope = Some("person".into());
            s.hub.tools.pages.pending_audio = Some(Recording {
                protected: false,
                levels: vec![0, 10, 42],
                recorded_at: "Dec 17 at 10:30 AM".into(),
                notes: "private notes".into(),
                attach: Some(true),
                bytes: vec![17; CHUNK + 1],
                segments: vec![],
                combined: false,
                speakers: vec![],
                clusters: vec![],
                text: "transcript".into(),
                duration: 3660000,
                id: "pending".into(),
            });
            s.persist_take(true);
            assert!(!s.recording_safe_to_close(cx));
            s.hub.tools.pages.pending_audio = None;
            s.restore_take("other", w, cx);
            assert!(s.hub.tools.pages.pending_audio.is_none());
            s.restore_take("person", w, cx);
            let audio = s.hub.tools.pages.pending_audio.as_ref().unwrap();
            assert!(audio.protected && audio.notes.is_empty() && audio.attach.is_none());
            assert_eq!(audio.duration, 3660000);
            assert_eq!(audio.levels, [0, 10, 42]);
            assert_eq!(audio.recorded_at, "Dec 17 at 10:30 AM");
            assert_eq!(audio.bytes, vec![17; CHUNK + 1]);
            assert_eq!(audio.id, "pending");
            s.erase_take();
            let store = s.desktop.store.as_ref().unwrap();
            for k in ["person/take", "person/take/0", "person/take/1"] {
                assert!(store.read(k).unwrap().is_none())
            }
        });
        std::fs::remove_dir_all(dir).unwrap();
        gpui_component::Root::new(view, w, cx)
    });
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn quit_checks_capture_in_another_workspace(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    cx.open_window(size(px(960.), px(720.)), |w, cx| {
        let recorder = cx.new(|cx| Workspace::new(w, cx));
        let chat = cx.new(|cx| Workspace::new(w, cx));
        recorder.update(cx, |s, _| s.hub.tools.pages.capture = true);
        chat.update(cx, |s, cx| assert!(!s.safe_to_quit(cx)));
        recorder.update(cx, |s, _| s.hub.tools.pages.capture = false);
        chat.update(cx, |s, cx| assert!(s.safe_to_quit(cx)));
        gpui_component::Root::new(chat, w, cx)
    });
}
