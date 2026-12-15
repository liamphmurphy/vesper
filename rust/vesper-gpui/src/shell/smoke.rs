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
                        let session = view.session.as_ref().unwrap();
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
}
