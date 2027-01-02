//! Drive the same composer and decision handlers as the buttons. Only compiled
//! for capture builds, against a new disposable chat with a fixed test prompt.
use super::*;
use std::time::Duration;

impl Workspace {
    /// Match the two messages and title from ChatComposerLayoutTests.wholeWindow.
    /// Only the fixture data changes. Use production layout and controls.
    pub fn reference(&mut self, narrow: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.compact = std::env::var_os("VESPER_GPUI_STANDARD").is_none();
        if !std::env::args().any(|s| s == "--scroll-bench") && self.route_fixture(0, w, cx) {
            return;
        }
        let page = &mut self.pages[0].page;
        page.title = if narrow {
            "Chat redesign mockups with a very long title in a narrow window"
        } else {
            "Chat redesign mockups"
        }
        .into();
        page.messages[0].body =
            "Can we fix the header and move the model next to the microphone?".into();
        page.messages[1].body = "**Chat now has its own header.**\n\nThe model and effort sit beside the microphone. Attachments and persona selection stay on the left.".into();
        if let Ok(name) = std::env::var("VESPER_GPUI_CARD") {
            page.messages[0].body = format!("Show me an example of the {name} block.");
            page.messages[1].body = rich::samples::fixture(&name);
            if let Some(prompt) = match name.as_str() {
                "ui-albums" | "ui-before-albums" => {
                    Some("Compare Dua Lipa’s Future Nostalgia and Radical Optimism.")
                }
                "ui-weather" | "ui-before-weather" => {
                    Some("When’s a good time for a walk in Portland, OR?")
                }
                "ui-fares" | "ui-before-fares" => {
                    Some("When is a $60 monthly pass cheaper than $3 tickets?")
                }
                "ui-timeline" => Some("Show me the timeline of Apollo 11."),
                "ui-diagram" => Some("How does a browser get data from a database?"),
                "ui-map" => Some("Where are Portland and Oregon City on a map?"),
                "ui-controls" => Some("Let me estimate the cost of tickets for a group."),
                "ui-savings" => Some("What happens if I invest $500 a month?"),
                _ => None,
            } {
                page.messages[0].body = prompt.into();
                page.title = "Sample conversation".into();
            }
        }
        let release = std::env::var("VESPER_GPUI_CARD").as_deref() == Ok("release");
        if release {
            page.title = "Release health".into();
            page.messages[0].body = "Are we under 1.5 seconds on both platforms yet?".into();
            page.messages[1].body = r#"**macOS is under target.** Linux still needs to shed 120 ms.

```chart
{"type":"line","title":"Cold launch","subtitle":"Median · 7 days · Target 1.5 s","y":{"unit":"s"},"categories":["Dec 9","Dec 10","Dec 11","Dec 12","Dec 13","Dec 14","Dec 15"],"series":[{"name":"macOS","values":[2.0,1.9,1.65,1.77,1.46,1.32,1.2]},{"name":"Linux","values":[2.24,2.07,2.13,1.94,1.87,1.71,1.62]}]}
```"#.into();
        }
        let d = &mut self.pages[0];
        use serde_json::json;
        d.meta = vec![
            json!({"id":"msg","role":"user","body_md":d.page.messages[0].body}),
            json!({"id":"reply","created_at":"2026-11-28T18:00:00Z","role":"assistant","persona":{"name":"Judy","color":"#ff529c"},"body_md":d.page.messages[1].body,"suggested_prompts":(["Show the diff","Explain the tests","Compare layouts"].map(|s|json!({"label":s,"prompt":s})))}),
        ];
        d.pushes = vec![
            json!({"message_id":"reply","pr_number":1052,"state":"pushed","title":"Keep Chat controls in the conversation","files":[{"path":"Header.swift","additions":25,"deletions":12}]}),
        ];
        if std::env::var("VESPER_GPUI_CARD").is_ok_and(|n| n.starts_with("ui-")) {
            d.pushes.clear();
            d.meta[1]["suggested_prompts"] = json!([]);
        }
        if release {
            d.pushes.clear();
            d.meta[1]["suggested_prompts"] = json!(
                ["Show daily values", "Run a Linux trace"].map(|s| json!({"label":s,"prompt":s}))
            );
        }
        d.execution = json!({"backend":"microVM"});
        d.extra = json!({"context_tokens":if release {44000} else {0},"effective_auto_rollover_tokens":500000,"effort":"high"});
        d.items = d
            .meta
            .iter()
            .filter_map(vesper_app_core::api::parse_chat_message)
            .collect();
        d.session = Some(Session::fixture());
        d.existing = Some("fixture".into());
        d.space_id = Some("space".into());
        d.persona = Some("Judy".into());
        d.current_model = Some("gpt-astra".into());
        d.current_repo = Some("Vesper".into());
        self.spaces.push(vesper_app_core::SpaceSummary {
            id: "space".into(),
            name: "Vesper".into(),
            color: Some("blue".into()),
        });
        self.models = json!([
            {"available":true,"harness":"claude-code","label":"Claude Code","models":[{"id":"default","label":"Default (recommended)","efforts":[]},{"id":"opus","label":"Opus 5.5","efforts":["low","medium","high"]}]},
            {"available":true,"harness":"codex","label":"Codex","models":[{"id":"gpt-astra","label":"GPT-6.3-Astra","default_effort":"medium","efforts":["low","medium","high","xhigh"]},{"id":"gpt-sol","label":"GPT-6.2-Sol","efforts":["low","medium","high"]}]},
            {"available":true,"harness":"antigravity","label":"Antigravity","models":[{"id":"neon","label":"Gemini 4 Neon","efforts":["low","medium","high"]}]}
        ]);
        if std::env::var_os("VESPER_GPUI_PICKER").is_some() {
            self.model_picker = Some(0);
        }
        if std::env::var_os("VESPER_GPUI_AUTO").is_some() {
            d.extra["auto_model"] = json!(true);
        }
        // Capture the composer's agent mode: `{"backend":"host","plan_mode":true}`.
        if let Some(execution) = std::env::var("VESPER_GPUI_EXECUTION")
            .ok()
            .and_then(|v| serde_json::from_str(&v).ok())
        {
            d.execution = execution;
        }
        d.editor
            .update(cx, |s, cx| s.set_placeholder("Message Judy…", w, cx));
        d.canvases = vec![json!({}), json!({})];
        if let Ok(name) = std::env::var("VESPER_GPUI_MOCK") {
            self.mockup(&name, w, cx);
            return;
        }
        if std::env::var_os("VESPER_GPUI_PALETTE").is_some() {
            self.show_palette(toolbar::palette::Mode::All, w, cx);
        }
        if std::env::var_os("VESPER_GPUI_SPLIT").is_some() {
            self.nav.select(1);
            self.show_route(Route::Page(hub::Destination::Reports), w, cx);
            self.tool_fixture(Route::Page(hub::Destination::Reports), 0, cx);
            self.nav.select(0);
            self.focus_document(w, cx);
            self.split_pane(false, w, cx);
        }
    }

    pub(super) fn smoke(&self, approve: bool, window: &Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let mut sent = false;
            let mut decided = false;
            let mut frames = 0;
            let mut previous = String::new();
            for _ in 0..300 {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let finished = this
                    .update_in(cx, |view, w, cx| {
                        let session = view.pages[0].session.as_ref().unwrap();
                        let capture = |file: &str, w: &mut Window| {
                            w.render_to_image().unwrap().save(file).unwrap()
                        };
                        if !sent && session.ready() {
                            view.pages[0]
                                .editor
                                .update(cx, |s, cx| s.set_value("persona: Atlas", w, cx));
                            view.send(w, cx);
                            sent = true;
                            println!("Sent via live composer");
                        } else if let Some(text) = session.partial.as_ref()
                            && *text != previous
                        {
                            previous = text.clone();
                            frames += 1;
                            if frames == 4 {
                                capture("target/stream.png", w);
                            }
                        } else if let Some(proposal) = &session.proposal
                            && !decided
                            && session.ready()
                        {
                            assert!(
                                frames > 1,
                                "Expected multiple SSE updates within the proposal turn"
                            );
                            assert_eq!(proposal.name, "Atlas");
                            capture("target/approval.png", w);
                            println!("Received proposal after {frames} distinct partial replies");
                            view.decide(approve, cx);
                            decided = true;
                        } else if decided && session.ready() && session.proposal.is_none() {
                            let messages = &view.pages[0].page.messages;
                            assert!(messages.iter().any(|m| m.author == "Vesper"
                                && m.body.contains(if approve {
                                    "approved Atlas"
                                } else {
                                    "declined Nova"
                                })));
                            assert_eq!(messages.iter().filter(|m| m.author == "You").count(), 1);
                            capture(
                                if approve {
                                    "target/approved.png"
                                } else {
                                    "target/declined.png"
                                },
                                w,
                            );
                            println!(
                                "Decision persisted. Rendered {frames} distinct partial replies."
                            );
                            assert!(messages.iter().any(|m| m.author == "Atlas") == approve);
                            cx.quit();
                            return true;
                        }
                        false
                    })
                    .unwrap();
                if finished {
                    return;
                }
            }
            panic!("Demo timed out (sent={sent}, decided={decided}, frames={frames})");
        })
        .detach();
    }

    pub(super) fn multi_check(&self, window: &Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let mut sent = false;
            let mut streamed = [false;2];
            let prompts = ["First conversation", "Second conversation"];
            for _ in 0..400 {
                cx.background_executor().timer(Duration::from_millis(80)).await;
                let done = this.update_in(cx, |view,w,cx| {
                    if view.pages.len() == 3 {
                        view.open_chat(w,cx);
                        view.open_chat(w,cx); // This one stays a local draft.
                    }
                    if !sent {
                        if [0,3,4].iter().any(|&i| !view.pages[i].session.as_ref().unwrap().ready()) {
                            return false;
                        }
                        for (position, &index) in [0,3].iter().enumerate() {
                            view.nav.select(if index==0 {0} else {2});
                            view.pages[index].editor.update(cx,|s,cx| s.set_value(prompts[position],w,cx));
                            view.send(w,cx);
                        }
                        view.nav.reorder(2,0);
                        view.nav.numbered(9);
                        view.pages[4].editor.update(cx,|s,cx| s.set_value("Unsent",w,cx));
                        view.focus_document(w,cx);
                        sent = true;
                        return false;
                    }
                    let mut settled = true;
                    for (position, &index) in [0,3].iter().enumerate() {
                        let doc = &view.pages[index];
                        let live = doc.session.as_ref().unwrap();
                        if let Some(text) = &live.partial {
                            assert!(!text.contains(prompts[1-position]));
                            streamed[position] = true;
                        }
                        if !live.ready() { settled = false; continue; }
                        assert_eq!(doc.page.messages[0].body,prompts[position]);
                        assert!(doc.page.messages.iter().any(|m| m.author == "Nova" && m.body.contains(prompts[position])));
                        assert!(!doc.page.messages.iter().any(|m| m.body.contains(prompts[1-position])));
                    }
                    if !settled {return false;}
                    assert_eq!(streamed,[true,true]);
                    assert!(view.pages[0].unread && view.pages[3].unread);
                    assert_eq!(view.pages[4].editor.read(cx).value().as_ref(),"Unsent");
                    assert_eq!(view.nav.current(),4);
                    assert!(view.pages[4].page.messages.is_empty());
                    println!("Concurrent replies stayed in their own chats after a reorder. Unsent draft preserved.");
                    cx.quit();
                    true
                }).unwrap();
                if done {return;}
            }
            panic!("Concurrent chat test timed out");
        }).detach();
    }

    pub(super) fn resume_check(&self, window: &Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this,cx| {
            let mut checked = 0;
            for _ in 0..200 {
                cx.background_executor().timer(Duration::from_millis(80)).await;
                let done = this.update_in(cx, |view,w,cx| {
                    assert!(!view.history_failed);
                    if view.pages.len() == 3 { return false; }
                    assert_eq!(view.pages.len(),5);
                    let index = 3 + checked;
                    if view.nav.current() != index {
                        view.navigate(index,w,cx);
                        return false;
                    }
                    let doc = &view.pages[index];
                    if !doc.session.as_ref().unwrap().ready() {return false;}
                    assert_eq!(doc.page.messages[0].body,doc.page.title);
                    assert!(doc.page.messages.iter().any(|m| m.author=="Nova" && m.body.contains(&doc.page.title)));
                    checked += 1;
                    if checked < 2 { return false; }
                    println!("Restored both server conversations and verified their message histories.");
                    cx.quit();
                    true
                }).unwrap();
                if done { return; }
            }
            panic!("History restore timed out");
        }).detach();
    }
}

impl Workspace {
    pub(super) fn workflows(&self, w: &Window, cx: &mut Context<Self>) {
        cx.spawn_in(w, async move |this, cx| {
            let mut step = 0;
            for _ in 0..400 {
                cx.background_executor()
                    .timer(Duration::from_millis(110))
                    .await;
                let done = this
                    .update_in(cx, |view, w, cx| {
                        if view.nav.current() != SPACES {
                            let d = &view.pages[view.nav.current()];
                            let Some(session) = &d.session else {
                                return false;
                            };
                            assert_eq!(session.error, None, "step {step}");
                            assert_eq!(d.notice, None, "step {step}");
                            if !session.ready() || d.mutating {
                                return false;
                            }
                        }
                        match step {
                            0 => {
                                view.pages[0].options.files.push("README.md".into());
                                let mut png = std::io::Cursor::new(Vec::new());
                                image::DynamicImage::new_rgb8(8,8).write_to(&mut png, image::ImageFormat::Png).unwrap();
                                view.pages[0].options.files.push(crate::live::Attachment::pasted(png.into_inner()).unwrap());
                                view.pages[0]
                                    .editor
                                    .update(cx, |s, cx| s.set_value("First draft", w, cx));
                                view.send(w, cx);
                            }
                            1 => {
                                assert_eq!(
                                    view.pages[0].meta[0]["attachments"]
                                        .as_array()
                                        .unwrap()
                                        .len(),
                                    2
                                );
                                view.toggle_bookmark(0, 0, w, cx);
                            }
                            2 => {
                                if view.pages[0].meta[0]["bookmarked"] != true {
                                    return false;
                                }
                                view.edit_last(0, w, cx);
                                assert_eq!(
                                    view.pages[0].editor.read(cx).value().as_ref(),
                                    "First draft"
                                );
                                view.pages[0]
                                    .editor
                                    .update(cx, |s, cx| s.set_value("Revised draft", w, cx));
                                view.send(w, cx);
                            }
                            3 => {
                                assert_eq!(view.pages[0].items[0].body_md, "Revised draft");
                                if view.pages[0].extra["revision"].is_null() {
                                    return false;
                                }
                                view.pages[0]
                                    .name
                                    .update(cx, |s, cx| s.set_value("Renamed", w, cx));
                                view.pages[0].prompt = Some(actions::Prompt::Rename);
                                view.confirm(0, w, cx);
                            }
                            4 => {
                                assert_eq!(view.pages[0].page.title, "Renamed");
                                view.fork_at(0, 1, w, cx);
                                view.submit_sheet(0, w, cx);
                            }
                            5 => {
                                assert_ne!(view.nav.current(), 0);
                                if view.pages[view.nav.current()].items.len() < 2 {
                                    return false;
                                }
                                println!(
                                    "Uploaded, bookmarked, edited, renamed and forked the chat."
                                );
                            }
                            6..=18 => {
                                if !view.check_spaces_step(step - 6, w, cx) {
                                    return false;
                                }
                            }
                            19 => {
                                let i = view.nav.current();
                                assert_eq!(view.space(i), "Design review");
                                assert_eq!(view.pages[i].items[0].body_md, "Check my space");
                            }
                            20 => {
                                let i = view.nav.current();
                                assert_eq!(view.space(i), "Design review");
                                assert!(view.pages[i].items.len() > 1);
                                view.pages[i]
                                    .editor
                                    .update(cx, |s, cx| s.set_value("Keep this unsent", w, cx));
                                view.pages[i].options.files.push("README.md".into());
                                view.ask_retry(i,w,cx);
                                view.submit_sheet(0,w,cx);
                            }
                            21 => {
                                let i = view.nav.current();
                                assert_eq!(
                                    view.pages[i].editor.read(cx).value().as_ref(),
                                    "Keep this unsent"
                                );
                                assert_eq!(view.pages[i].options.files.len(), 1);
                                view.pages[i].options.files.clear();
                            }
                            22..=31 => {
                                if !view.check_panels(step - 22, w, cx) {
                                    return false;
                                }
                            }
                            32 | 33 => {
                                let i = view.nav.current();
                                if view.pages[i].extra["revision"].is_null() {
                                    return false;
                                }
                                assert_eq!(view.pages[i].archived, step == 33);
                                view.pages[i].prompt = Some(actions::Prompt::Archive);
                                view.confirm(i, w, cx);
                            }
                            34 => {
                                let i = view.nav.current();
                                assert!(!view.pages[i].archived);
                                view.show_spaces(view.pages[i].space_id.clone(), w, cx);
                            }
                            35 => {
                                if !view.space_view_ready() {
                                    return false;
                                }
                                w.render_to_image()
                                    .unwrap()
                                    .save("target/space-chats.png")
                                    .unwrap();
                                view.searching = true;
                                view.search
                                    .update(cx, |s, cx| s.set_value("Revised draft", w, cx));
                                view.search_messages(w, cx);
                            }
                            36 => {
                                let Some(hit) = view
                                    .matches
                                    .hits
                                    .iter()
                                    .find(|hit| hit["chat_title"] == "Renamed")
                                    .cloned()
                                else {
                                    return false;
                                };
                                view.open_hit(&hit, w, cx);
                            }
                            37 => {
                                if view.nav.current() != 0 {
                                    return false;
                                }
                                assert!(view.pages[0].jump.is_none());
                                assert_eq!(view.pages[0].items[0].body_md, "Revised draft");
                                println!("Found a message by body and opened the original chat.");
                                w.render_to_image().unwrap().save("target/chat-result.png").unwrap();
                                // Bypass the local mutation handler to simulate a second device.
                                let d=&view.pages[0];
                                d.editor.update(cx,|s,cx|s.set_value("Keep across refresh",w,cx));
                                let path=format!("/api/v1/chats/{}",d.existing.as_ref().unwrap());
                                let data=serde_json::json!({"revision":d.extra["revision"],"title":"Remote rename"});
                                view.request(vesper_transport::Method::PATCH,path,Some(data),w,cx,|_,result,_,_|{result.expect("external edit");});
                            }
                            38=>{
                                let d=&view.pages[0];
                                if d.page.title!="Remote rename"{return false;}
                                assert_eq!(d.editor.read(cx).value().as_ref(),"Keep across refresh");
                                println!("Reconciled a second device’s edit over SSE and preserved the draft.");
                                cx.quit();return true;
                            }
                            _ => unreachable!(),
                        }
                        step += 1;
                        println!("Completed workflow step {step}");
                        false
                    })
                    .unwrap();
                if done {
                    return;
                }
            }
            panic!("Workflow timeout at step {step}");
        })
        .detach();
    }
}

impl Workspace {
    pub(super) fn interrupt_check(&self, window: &Window, cx: &mut Context<Self>) {
        cx.spawn_in(window,async move|this,cx|{
            let mut step=0;
            for _ in 0..350{
                cx.background_executor().timer(Duration::from_millis(80)).await;
                if this.update_in(cx,|ws,w,cx|{
                    let d=&mut ws.pages[0];
                    let s=d.session.as_ref().unwrap();
                    assert_eq!(s.error,None,"intervention step {step}");
                    if d.mutating{return false;}
                    match step{
                        0=>{
                            if !s.ready(){return false;}
                            let prompt="Please check the release. ".repeat(48);
                            d.editor.update(cx,|s,cx|s.set_value(prompt,w,cx));
                            ws.send(w,cx);
                        }
                        1=>{
                            if s.partial.is_none(){return false;}
                            d.editor.update(cx,|s,cx|s.set_value("Queue this",w,cx));
                            ws.intervene(0,"followups",w,cx);
                        }
                        2=>{
                            assert_eq!(d.notice,None);
                            let Some(id)=d.followups.first().and_then(|q|q["id"].as_str()).map(str::to_owned)else{return false;};
                            d.notice=None;
                            ws.remove_queued(0,&id,w,cx);
                        }
                        3=>{
                            assert_eq!(d.notice,None);
                            if !d.followups.is_empty(){return false;}
                            assert_eq!(d.editor.read(cx).value().as_ref(),"Queue this");
                            d.editor.update(cx,|s,cx|s.set_value("Review the tests first",w,cx));
                            ws.intervene(0,"steer",w,cx);
                        }
                        4=>{
                            assert_eq!(d.interruptions.steer.as_deref(),Some("Review the tests first"));
                            assert!(d.editor.read(cx).value().is_empty());
                            d.editor.update(cx,|s,cx|s.set_value("Unsent while stopping",w,cx));
                            ws.intervene(0,"cancel",w,cx);
                        }
                        5=>{
                            assert!(d.interruptions.stopping());
                            if !s.ready(){return false;}
                            assert_eq!(d.editor.read(cx).value().as_ref(),"Unsent while stopping");
                            assert!(d.items.iter().all(|it|it.body_md!="Queue this"));
                            println!("Queued and removed a follow-up, steered and stopped the turn. Draft preserved.");
                            cx.quit();return true;
                        }
                        _=>unreachable!(),
                    }
                    step+=1;
                    false
                }).unwrap(){return;}
            }
            panic!("Timeout in intervention step {step}");
        }).detach();
    }

    /// Records the window through one turn that opens with a line, calls a
    /// tool and answers with rich blocks, from the first delta until the saved
    /// reply has been on screen a while, then shows the turn's start. Frames
    /// go to `target/settle-frames` for review beside the logged turn state;
    /// `settling_a_streamed_reply_keeps_its_text_and_pictures_in_place`
    /// asserts the same handover frame by frame.
    pub(super) fn settle_check(&self, window: &Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let dir = std::path::Path::new("target/settle-frames");
            let _ = std::fs::remove_dir_all(dir);
            std::fs::create_dir_all(dir).unwrap();
            let (mut sent, mut shots, mut settled_at) = (false, Vec::new(), None);
            let started = std::time::Instant::now();
            for tick in 0..4000 {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let done = this
                    .update_in(cx, |ws, w, cx| {
                        let d = &mut ws.pages[0];
                        let s = d.session.as_ref().unwrap();
                        assert_eq!(s.error, None);
                        // macOS stops painting a covered window, which
                        // would freeze every recorded frame.
                        if !w.is_window_active() {
                            cx.activate(true);
                            w.activate_window();
                        }
                        w.refresh();
                        if !sent {
                            if s.ready() {
                                d.editor
                                    .update(cx, |e, cx| e.set_value("read settle-demo", w, cx));
                                ws.send(w, cx);
                                sent = true;
                            }
                            return false;
                        }
                        let (busy, partial) = (s.busy, s.partial.as_ref().map_or(0, String::len));
                        if shots.is_empty() && partial == 0 {
                            return false;
                        }
                        if !busy && settled_at.is_none() && !d.items.is_empty() {
                            settled_at = Some(shots.len());
                        }
                        shots.push(shrink(&w.render_to_image().unwrap()));
                        let n = shots.len() - 1;
                        println!(
                            "settle-frame {n} t={}ms busy={busy} partial={partial} rows={}",
                            started.elapsed().as_millis(),
                            d.page.messages.len()
                        );
                        // Show the start of the turn for the last frames.
                        if settled_at.is_some_and(|at| n == at + 60) {
                            d.scroll.state.scroll_to(gpui::ListOffset::default());
                        }
                        settled_at.is_some_and(|at| n > at + 90)
                    })
                    .unwrap();
                if done {
                    for (n, shot) in shots.iter().enumerate() {
                        shot.save(dir.join(format!("{n:04}.png"))).unwrap();
                    }
                    println!("settle-summary settled_frame={}", settled_at.unwrap());
                    let _ = this.update(cx, |_, cx| cx.quit());
                    return;
                }
                assert!(tick < 3999, "Timed out waiting for the turn to settle");
            }
        })
        .detach();
    }
}

// A third-size copy keeps a few seconds of frames in memory. Encoding PNGs
// while recording would slow capture enough to hide short flashes.
fn shrink(image: &image::RgbaImage) -> image::RgbaImage {
    let (w, h) = image.dimensions();
    image::RgbaImage::from_fn(w / 3, h / 3, |x, y| *image.get_pixel(x * 3, y * 3))
}

impl Workspace {
    fn mockup(&mut self, mode: &str, w: &mut Window, cx: &mut Context<Self>) {
        use serde_json::json;
        self.compact = false;
        self.area = sidebar::Area::Chats;
        self.account.name = "Liam Murphy".into();
        self.search
            .update(cx, |e, cx| e.set_placeholder("Search chats", w, cx));
        let now = jiff::Zoned::now();
        let d = &mut self.pages[0];
        d.page.title = "Roadmap review".into();
        d.saved = true;
        d.last_activity = Some(now.timestamp());
        d.space_id = None;
        d.pushes.clear();
        d.canvases.clear();
        d.extra["context_tokens"] = json!(44000);
        d.current_repo = Some("vesper".into());
        d.page.messages[0].body =
            "Can you check the v1.0 roadmap against what’s shipped and flag anything still open?"
                .into();
        d.page.messages[1].body="I checked the [v1.0 roadmap](https://example.org/roadmap) against the latest build. Chat streaming and Knowledge sync both passed.\n\n| Release checks | Status |\n|---|---|\n| Chat streaming | Passed |\n| Knowledge sync | Passed |\n| Global search | Needs review |\n\n**Global search** is the one to revisit. The request timed out before results came back, so I can’t confirm it’s working across apps.".into();
        if matches!(mode, "forecast" | "scoreboard") {
            let forecast = mode == "forecast";
            d.page.title = if forecast {
                "Lake trail"
            } else {
                "City league"
            }
            .into();
            d.page.messages[0].body = if forecast {
                "When should we start the hike?"
            } else {
                "How did the local teams do?"
            }
            .into();
            let lead = if forecast {
                "Start by **10 AM** to get back before the afternoon showers."
            } else {
                "**Valley won 2–1.** The second game kicks off at 6 PM."
            };
            d.page.messages[1].body = format!("{lead}\n\n{}", rich::samples::fixture(mode));
        }
        d.meta[0]["body_md"] = json!(d.page.messages[0].body);
        d.meta[1] = json!({"id":"reply","created_at":now.timestamp().to_string(),"role":"assistant","persona":{"name":"Judy"},"body_md":d.page.messages[1].body});
        d.meta[1]["run_id"] = json!("test");
        d.meta[1]["turn_seq"] = json!(1);
        if !matches!(mode, "forecast" | "scoreboard") {
            d.activity.sample_turn();
        }
        d.items = d
            .meta
            .iter()
            .filter_map(vesper_app_core::api::parse_chat_message)
            .collect();
        d.editor
            .update(cx, |s, cx| s.set_placeholder("Message Judy…", w, cx));
        self.inspector = matches!(mode, "branch" | "workbench");
        if self.inspector {
            d.existing = Some("mock-review".into());
            d.review.mockup(mode == "branch");
        }
        self.pages[NOTE].page.title = "Knowledge".into();
        for (i, t) in [
            "GPUI migration",
            "Command palette search",
            "Chat redesign mockups",
            "Calendar sync",
            "Model picker polish",
            "Desktop performance",
            "Knowledge graph",
            "Library uploads",
            "Workflow editor",
            "Release checklist",
        ]
        .iter()
        .enumerate()
        .rev()
        {
            let mut page = Document::new(Page::chat(t), false, w, cx);
            page.last_activity = Some(if i < 5 {
                now.timestamp()
                    .checked_sub(jiff::SignedDuration::from_millis((i + 1) as i64))
                    .unwrap()
            } else {
                now.yesterday().unwrap().timestamp()
            });
            page.saved = i == 0;
            page.unread = i == 0;
            self.pages.push(page);
        }
        self.models.as_array_mut().unwrap().swap(0, 1);
        self.models[0]["models"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"terra","label":"GPT-6.1-Terra"}));
        self.models[1]["models"][0] = json!({"id":"opus","label":"Opus 5.5"});
        self.models[1]["models"][1] = json!({"id":"sonnet","label":"Sonnet 5.5"});
        self.models[2]["models"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"carbon","label":"Gemini 4 Carbon"}));
        if matches!(
            mode,
            "work-log" | "work-done" | "agents-live" | "agents-done"
        ) {
            let d = &mut self.pages[0];
            d.page.title = "Release review".into();
            d.page.messages[0].body =
                "Can you review the release checklist and verify the install tests?".into();
            d.page.messages[1].body="Both fixes landed, and the install tests passed on macOS. The release is ready to review.".into();
            d.activity = Default::default();
            // A Space chat draws the rail under the avatar instead of inside the text.
            if std::env::var_os("VESPER_GPUI_SPACE").is_some() {
                d.space_id = Some("space".into());
            }
            let live = matches!(mode, "work-log" | "agents-live");
            if mode.starts_with("agents") {
                d.activity.sample_agents(live);
            } else {
                d.activity.sample_log(live);
            }
            d.scroll.scroll_to_bottom();
            if live {
                d.page.messages.truncate(1);
                d.meta.truncate(1);
                d.items.truncate(1);
                d.session.as_mut().unwrap().busy = true;
            }
            // A step picked on the rail, open in the Work pane.
            if let Some(ix) = std::env::var("VESPER_GPUI_STEP")
                .ok()
                .and_then(|v| v.parse().ok())
            {
                d.activity.sample_selection(ix);
                self.show_work(0, w, cx);
            }
        }
        // Asides asked while Judy worked: "asides-live" while the second turn
        // runs, "asides-folded" and "asides-open" after it, and
        // "asides-before" with the same transcript and no asides.
        if mode.starts_with("asides") {
            let live = mode == "asides-live";
            let at = |mins: i64| {
                now.timestamp()
                    .checked_sub(jiff::SignedDuration::from_mins(mins))
                    .unwrap()
                    .to_string()
            };
            let d = &mut self.pages[0];
            d.page.title = "Release review".into();
            d.activity = Default::default();
            d.meta = vec![
                json!({"id":"u1","role":"user","created_at":at(30),"body_md":"Can you review the release checklist and verify the install tests?"}),
                json!({"id":"r1","role":"assistant","created_at":at(24),"persona":{"name":"Judy"},"body_md":"Both fixes landed, and the install tests passed on macOS. The release is ready to review."}),
                json!({"id":"u2","role":"user","created_at":at(12),"body_md":"Now run the Linux install suite and compare launch times."}),
            ];
            if !live {
                d.meta.push(json!({"id":"r2","role":"assistant","created_at":at(2),"persona":{"name":"Judy"},"body_md":"The Linux suite passed. Cold launch is **1.62 s** on Linux and 1.2 s on macOS, so Linux still needs to shed about 120 ms."}));
            }
            d.items = d
                .meta
                .iter()
                .filter_map(vesper_app_core::api::parse_chat_message)
                .collect();
            if mode != "asides-before" {
                d.asides = vec![
                    json!({"id":"a1","title":"Aside: Which checklist items are still open?","state":"idle","created_at":at(27),"last_message_at":at(26),"preview":"Only the notarization step. Everything else on the checklist is checked off."}),
                    json!({"id":"a2","title":"Aside: How long does the Linux suite usually take?","state":if live {"running"} else {"idle"},"created_at":at(10),"last_message_at":at(9),"preview":if live {serde_json::Value::Null} else {json!("About six minutes on the shared runner, most of it in the Wayland tests.")}}),
                    json!({"id":"a3","title":"Aside: Is the launch trace from today's build?","state":"idle","created_at":at(8),"last_message_at":at(7),"preview":"Yes. It's from this morning's nightly, commit 4f2c1a9."}),
                    json!({"id":"a4","title":"Aside: Can you also check the Windows build?","state":"failed","error":"The aside's harness stopped before answering.","created_at":at(6)}),
                    json!({"id":"t1","title":"Thread on the fixes","state":"idle","anchor_message_id":"r1","created_at":at(5),"preview":"About that fix."}),
                ];
            }
            if mode == "asides-open" {
                d.open_asides.insert("r2".into());
            }
            if live {
                d.session.as_mut().unwrap().busy = true;
            }
            d.rebuild();
            d.scroll.scroll_to_bottom();
        }
        if matches!(
            mode,
            "skill" | "skill-locked" | "push-review" | "wisp-draft" | "command-review"
        ) {
            self.compact = std::env::var_os("VESPER_GPUI_STANDARD").is_none();
            let d = &mut self.pages[0];
            d.existing = Some("review".into());
            d.page.title = "Release checklist and desktop rollout review".into();
            if mode == "wisp-draft" {
                d.proposals.wisp_sample();
            } else if mode == "command-review" {
                d.permissions.command_sample();
                d.execution = json!({"current_backend":"host","host_node":{"name":"Mac mini","hostname":"Studio","online":true,"os":"macOS"}});
            } else if mode == "push-review" {
                d.pushes = d.proposals.push_sample();
                d.proposals.place(&d.meta, d.more);
            } else {
                d.proposals.skill_sample(mode == "skill-locked");
            }
            d.scroll.scroll_to_bottom();
        }
        if matches!(mode, "learning-module" | "learning-outline") {
            self.compact = std::env::var_os("VESPER_GPUI_STANDARD").is_none();
            let d = &mut self.pages[0];
            d.existing = Some("review".into());
            d.page.title = "Test learning module".into();
            d.page.messages[0].body = "Please create a test learn module for me".into();
            d.page.messages[1].body = "I started a test Guided Learning module on spaced repetition basics, at the new level with a 15-minute budget. Vesper is drafting the outline now; you review and approve it before the lessons are written.".into();
            d.proposals.learning_sample(if mode == "learning-outline" {
                "outline_ready"
            } else {
                "scoping"
            });
            d.proposals.place(&d.meta, d.more);
            d.scroll.scroll_to_bottom();
        }
        if mode == "new-chat" {
            self.compact = std::env::var_os("VESPER_GPUI_STANDARD").is_none();
            self.pages[0].existing = Some("recent".into());
            self.repos.push(vesper_app_core::RepositorySummary {
                id: "repo".into(),
                name: "Vesper".into(),
                url: "vesper".into(),
            });
            self.open_chat(w, cx);
            let i = self.nav.current();
            self.pages[i].session = Some(Session::fixture());
            self.update_personas(&json!({"personas":[{"name":"Iris","id":"iris","is_default":true,"color":"#9b72cc"}]}),w,cx);
        }
        if mode == "model" {
            self.model_picker = Some(0);
        }
        if mode == "palette" {
            self.mock_palette(w, cx);
        }
    }
}
