//! Drive the same composer and decision handlers as the buttons. Only compiled
//! for capture builds, against a new disposable chat with a fixed test prompt.
use super::*;
use std::time::Duration;

impl Workspace {
    /// Match the two messages and title from ChatComposerLayoutTests.wholeWindow.
    /// Only the fixture data changes. Use production layout and controls.
    pub fn reference(&mut self, narrow: bool) {
        self.compact = std::env::var_os("VESPER_GPUI_STANDARD").is_none();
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
                    if view.pages.len() == 2 {
                        view.open_chat(w,cx);
                        view.open_chat(w,cx); // This one stays a local draft.
                    }
                    if !sent {
                        if [0,2,3].iter().any(|&i| !view.pages[i].session.as_ref().unwrap().ready()) {
                            return false;
                        }
                        for (position, &index) in [0,2].iter().enumerate() {
                            view.nav.select(index);
                            view.pages[index].editor.update(cx,|s,cx| s.set_value(prompts[position],w,cx));
                            view.send(w,cx);
                        }
                        view.nav.reorder(2,0);
                        view.nav.numbered(9);
                        view.pages[3].editor.update(cx,|s,cx| s.set_value("Unsent",w,cx));
                        view.focus_document(w,cx);
                        sent = true;
                        return false;
                    }
                    let mut settled = true;
                    for (position, &index) in [0,2].iter().enumerate() {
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
                    assert!(view.pages[0].unread && view.pages[2].unread);
                    assert_eq!(view.pages[3].editor.read(cx).value().as_ref(),"Unsent");
                    assert_eq!(view.nav.current(),3);
                    assert!(view.pages[3].page.messages.is_empty());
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
                    if view.pages.len() == 2 { return false; }
                    assert_eq!(view.pages.len(),4);
                    let index = 2 + checked;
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
