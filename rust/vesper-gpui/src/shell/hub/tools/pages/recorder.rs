use super::*;
pub(super) struct Recording {
    notes: String,
    attach: Option<bool>,
    bytes: Vec<u8>,
    segments: Vec<Value>,
    combined: bool,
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
        let epoch = self.account.epoch;
        cx.spawn_in(w, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async { Recording::capture() })
                .await;
            let _ =
                this.update_in(cx, |s, w, cx| {
                    if s.account.epoch != epoch {
                        return;
                    }
                    s.hub.tools.pages.capture = false;
                    match result {
                        Ok(Some(mut audio)) => {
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
                            s.hub.tools.pages.pending_audio = Some(audio)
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
                    if let Some(audio)=s.hub.tools.pages.pending_audio.take(){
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
    fn play_recording(&self, id: String, ms: i64, w: &mut Window, cx: &mut Cx) {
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
                .spawn(async move {
                    {
                        #[cfg(target_os = "macos")]
                        {
                            library::reader_at(bytes?, "Meeting.m4a".into(), false, ms)
                        }
                        #[cfg(not(target_os = "macos"))]
                        {
                            let _ = ms;
                            library::open_reader(bytes?, "Meeting.m4a".into())
                        }
                    }
                })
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
            let record=card().gap_3().w_full().max_w(px(560.))
            .child(label("New recording"))
            .child(muted("Microphone   ·   Optional system audio on macOS 26"))
            .child(muted("Transcription runs on this Mac when speech recognition is available. Review the recording before saving it to your server."))
            .child(link("capture",if pages.capture{"Recording or transcribing…"}else{"Start recording…"},cx,Self::start_capture).primary().w_full().disabled(self.client.is_none()||pages.capture||!cfg!(target_os="macos")))
            .child(link("notes","Create meeting notes without audio…",cx,|s,w,cx|s.meeting_form("","",w,cx)));
            d = d
                .child(stack().items_center().py_5().child(record))
                .child(heading("Recordings"));
        }
        if let Some(audio) = &pages.pending_audio {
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
                            .disabled(self.hub.busy || (has_notes && audio.attach.is_none())),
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
                    .child(label(format!("Unsaved {} · {} seconds", if audio.combined {"microphone and system audio"}else{"microphone recording"}, audio.duration / 1000)))
                    .child(muted("Audio is in memory until you quit. Save uploads audio and available transcript to your server."))
                    .when(has_notes,|v|v.child(label("Private scratchpad")).child(stack().id("notes-review").max_h(px(155.)).overflow_y_scroll().child(audio.notes.clone()))
                        .child(row().flex_wrap().children([(true,"Attach to recording"),(false,"Discard notes after save")].into_iter().map(|(attach,name)|
                            tab(name,name,audio.attach==Some(attach)).disabled(self.hub.busy||valid(&audio.id)).on_click(cx.listener(move|s,_,_,cx|{
                                if let Some(a)=&mut s.hub.tools.pages.pending_audio{a.attach=Some(attach)}cx.notify()
                            })))))
                        .child(muted("Notes stay in memory until you save, discard or quit.")))
                    .children(audio.speakers.iter().map(|(channel,input)|row().child(label(format!("{channel} speaker"))).child(Input::new(input).aria_label(format!("{channel} speaker")).disabled(self.hub.busy))))
                    .when(audio.segments.is_empty(), |d|d.child(muted("No local transcript available.")))
                    .child(stack().id("speaker-review").max_h(px(300.)).overflow_y_scroll().children(audio.segments.iter().map(|t|{
                        let secs=n(t,"start_ms")/1000;
                        lines_view(format!("{:02}:{:02} · {}  {}",secs/60,secs%60,field(t,"speaker"),field(t,"text")))
                    })))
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
                .child(link("play", "Play", cx, move |s, w, cx| s.play_recording(playback.clone(),0,w,cx)).disabled(n(v, "audio_size") == 0))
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
        for (i, t) in array(v, "segments").iter().enumerate() {
            let ms = n(t, "start_ms").max(0);
            let key = id.to_owned();
            d = d.child(
                row()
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
            let key = if valid(field(a, "id")) {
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
    fn find_words(&mut self, w: &mut Window, cx: &mut Cx) {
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
    fn saved_voices(&mut self, w: &mut Window, cx: &mut Cx) {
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
                        .action("Delete…", |s, f, w, cx| {
                            let id = required(&f[0])?.to_owned();
                            let sh = Sheet::new(
                                "Delete this voiceprint?",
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
            .line("Query", "", w, cx)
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
        let sh=Sheet::new("Export meeting",format!("Knowledge page · {}\nCombine notes, transcript and context.\n\nOpen reminders to sync\n{}",title(&v),if items.is_empty(){"None"}else{&items}))
            .line("Destination folder","Meetings",w,cx).pick("Reminders",&["Leave unchanged","Sync action items"],"Leave unchanged")
            .action("Export",move|s,f,w,cx|{
                let data=json!({"folder":f[0],"sync_reminders":f[1]=="Sync action items"});
                s.sheet_request(Method::POST,format!("/api/v1/recordings/{}/fuse-export",field(&v,"id")),Some(data),w,cx,|s,_,w,cx|{s.close_sheet(cx);s.refresh_hub(w,cx)});Ok(())
            });
        self.show_sheet(sh, w, cx)
    }
}
