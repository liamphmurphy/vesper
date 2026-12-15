use super::*;
pub(super) struct Recording {
    bytes: Vec<u8>,
    text: String,
    duration: i64,
    id: String,
}
impl Recording {
    fn capture() -> Result<Option<Self>, &'static str> {
        let path = std::env::current_exe()
            .map_err(|_| "Missing app bundle")?
            .with_file_name("VesperRecorder");
        let out = std::process::Command::new(path)
            .env_clear()
            .output()
            .map_err(|_| "Microphone capture requires the macOS 26 app bundle.")?;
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
            bytes,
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
        let epoch = self.account.epoch;
        cx.spawn_in(w, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async { Recording::capture() })
                .await;
            let _ =
                this.update_in(cx, |s, _, cx| {
                    if s.account.epoch != epoch {
                        return;
                    }
                    s.hub.tools.pages.capture = false;
                    match result {
                        Ok(Some(audio)) => s.hub.tools.pages.pending_audio = Some(audio),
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
        let Some(audio) = self.hub.tools.pages.pending_audio.as_ref() else {
            return;
        };
        if valid(&audio.id) {
            self.upload_audio(audio.id.clone(), w, cx);
            return;
        }
        let data = json!({"title":jiff::Zoned::now().strftime("Recording · %b %-d %H:%M").to_string(),"status":"transcribing"});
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
                let segments = json!({"replace":true,"segments":[{"id":"mic","start_ms":0,"end_ms":duration,"speaker":"Microphone","text":audio.text}]});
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
                    s.hub.tools.pages.pending_audio = None;
                    if s.route() == Some(Route::Page(Recorder)) {
                        s.open_page(Recorder, &id, w, cx)
                    }
                } else {
                    s.hub.notice = Some("Retry to finish saving this recording.".into())
                }
            },
        )
    }
    fn play_recording(&self, id: String, w: &mut Window, cx: &mut Cx) {
        let Some(client) = &self.client else { return };
        let rx = client.recording_audio(id.clone(), None);
        let epoch = self.account.epoch;
        cx.spawn_in(w, async move |this, cx| {
            let bytes = rx.recv().await.unwrap_or(Err("Audio unavailable"));
            if !this
                .update_in(cx, |s, _, _| {
                    s.account.epoch == epoch
                        && s.selected(Recorder) == id
                        && s.route() == Some(Route::Page(Recorder))
                })
                .unwrap_or(false)
            {
                return;
            }
            let result = cx
                .background_executor()
                .spawn(async move { library::open_reader(bytes?, "Meeting.m4a".into()) })
                .await;
            if let Err(e) = result {
                let _ = this.update_in(cx, |s, _, cx| {
                    s.hub.notice = Some(e.into());
                    cx.notify()
                });
            }
        })
        .detach()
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
            let record=card().gap_3().w_full().max_w(px(560.))
            .child(label("New recording"))
            .child(muted("In person   ·   Microphone only"))
            .child(muted("Transcription runs on this Mac when speech recognition is available. Review the recording before saving it to your server."))
            .child(link("capture",if pages.capture{"Recording or transcribing…"}else{"Start recording…"},cx,Self::start_capture).primary().w_full().disabled(self.client.is_none()||pages.capture||!cfg!(target_os="macos")))
            .child(link("notes","Create meeting notes without audio…",cx,|s,w,cx|s.meeting_form("","",w,cx)));
            d = d
                .child(stack().items_center().py_5().child(record))
                .child(heading("Recordings"));
        }
        if let Some(audio) = &pages.pending_audio {
            let mut controls = row();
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
                        link("upload", "Save to server", cx, Self::save_audio)
                            .primary()
                            .disabled(self.hub.busy),
                    )
                    .child(
                        link("discard-prompt", "Discard…", cx, |s, _, cx| {
                            s.hub.tools.pages.confirm_discard = true;
                            cx.notify()
                        })
                        .disabled(self.hub.busy),
                    );
            }
            d = d.child(
                card()
                    .child(label(format!("Unsaved microphone recording · {} seconds", audio.duration / 1000)))
                    .child(muted("Audio is in memory until you quit. Save uploads audio and available transcript to your server."))
                    .child(lines_view(audio.text.chars().take(480).collect::<String>()))
                    .child(controls),
            )
        }
        if id.is_empty() {
            return d.child(self.index_cards(Recorder, cx));
        }
        let v = self.hub.data("Recording");
        if v["id"] != id {
            return d.child(muted("Loading recording…"));
        }
        let path = format!("recordings/{id}");
        let edit = path.clone();
        let playback = id.to_string();
        let fields = [
            string(v, "title"),
            string(v, "notes_md"),
            string(v, "summary_md"),
        ];
        d = d.child(row().child(heading(title(v))).child(status(field(v, "status")))).child(
            row()
                .flex_wrap()
                .child(link("play", "Play", cx, move |s, w, cx| s.play_recording(playback.clone(), w, cx)).disabled(n(v, "audio_size") == 0))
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
        for (heading, key) in [
            ("Notes", "notes_md"),
            ("Summary", "summary_md"),
            ("Transcript", "transcript_text"),
        ] {
            if !field(v, key).is_empty() {
                d = d.child(
                    card()
                        .child(label(heading))
                        .child(lines_view(string(v, key))),
                )
            }
        }
        for a in array(v, "action_items") {
            d = d.child(muted(format!(
                "{}   ·   {}",
                field(a, "owner"),
                field(a, "text")
            )))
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
            bytes: b"synthetic audio transfer fixture".to_vec(),
            text: "Test transcript".into(),
            duration: 1000,
            id: String::new(),
        });
        self.save_audio(w, cx)
    }
}
