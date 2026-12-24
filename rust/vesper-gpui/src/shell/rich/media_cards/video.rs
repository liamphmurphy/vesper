//! A video is inert until an explicit click. The only remote frame is the
//! fixed YouTube player. Never pass a recommendation URL or note to WebKit.
use super::*;

const MAX_SECONDS: i64 = 7 * 24 * 3600;

pub(super) fn moment_url(id: &str, at: i64) -> String {
    format!(
        "https://www.youtube.com/watch?v={id}&t={}s",
        at.clamp(0, MAX_SECONDS)
    )
}

#[cfg(any(target_os = "macos", test))]
fn player_document(id: &str, at: i64) -> Option<String> {
    if id.len() != 11
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        || !(0..=MAX_SECONDS).contains(&at)
    {
        return None;
    }
    Some(
        include_str!("player.html")
            .replace("VIDEO_ID", id)
            .replace("START_SECONDS", &at.to_string()),
    )
}

#[derive(Default)]
struct Player {
    #[cfg(target_os = "macos")]
    web: Option<crate::shell::embed::Video>,
    open: bool,
}

impl Player {
    fn start(&mut self, id: &str, at: i64, w: &mut Window, cx: &mut App) {
        #[cfg(target_os = "macos")]
        {
            self.web = player_document(id, at)
                .and_then(|source| crate::shell::embed::Video::new(&source, w, cx));
            self.open = self.web.is_some();
        }
        #[cfg(not(target_os = "macos"))]
        let _ = w;
        if !self.open {
            cx.open_url(&moment_url(id, at))
        }
    }

    fn time(&self) -> Option<i64> {
        #[cfg(target_os = "macos")]
        if let Some(v) = &self.web {
            return v.time().filter(|n| (0..=MAX_SECONDS).contains(n));
        }
        None
    }
}

pub(super) struct Video<'a> {
    pub id: &'a str,
    pub selected: i64,
    pub image: Option<Arc<Image>>,
    pub chapters: Vec<(i64, String)>,
    pub title: Option<String>,
    pub publisher: String,
}

impl Video<'_> {
    pub(super) fn render(
        self,
        base: Div,
        reply: Option<&Reply>,
        state: &Entity<State>,
        w: &mut Window,
        cx: &mut App,
    ) -> Div {
        let id = self.id.to_owned();
        let selected = self.selected.clamp(0, MAX_SECONDS);
        let key = format!(
            "inline-video-{}-{}-{}",
            state.entity_id(),
            id,
            reply
                .and_then(|r| r.message.as_deref())
                .unwrap_or("preview")
        );
        let player = w.use_keyed_state(key, cx, |_, _| Player::default());
        let playing = player.read(cx).open;
        let mut surface = div()
            .w_full()
            .aspect_ratio(16. / 9.)
            .min_h(px(166.))
            .max_h(px(380.))
            .overflow_hidden()
            .rounded(px(12.));
        if !playing {
            let target = player.clone();
            let video = id.clone();
            let play = Button::new("play-video")
                .ghost()
                .size_full()
                .border_0()
                .p_0()
                .debug_selector(|| "play-video".into())
                .accessibility_label(format!("Play video from {}", timestamp(selected)))
                .tooltip("Play on YouTube · contacts YouTube")
                .child(
                    photo(self.image, 0, ObjectFit::Contain)
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .rounded_full()
                                .p_3()
                                .bg(rgb(hig::CHROME))
                                .child(hig::icon(Glyph::Play, TEXT, 24.)),
                        )
                        .child(
                            div()
                                .absolute()
                                .bottom_3()
                                .left_3()
                                .text_sm()
                                .rounded_md()
                                .p_1()
                                .bg(rgb(hig::CHROME))
                                .child(format!("Play from {}", timestamp(selected))),
                        ),
                )
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    target.update(cx, |p, cx| {
                        p.start(&video, selected, w, cx);
                        cx.notify()
                    })
                });
            surface = surface.child(play);
        }
        #[cfg(target_os = "macos")]
        if let Some(web) = &player.read(cx).web
            && !viewer::covered(w, cx)
            && !w.has_active_prompt()
        {
            surface = surface.child(web.view.clone());
        }
        let mut body = base.child(surface);
        let mut actions = row().gap_1();
        let has_chapters = self.chapters.len() > 1;
        let open = state.read(cx).expanded == Some(true);
        if has_chapters {
            actions = actions.child(
                chip(
                    "moments",
                    if open { "Hide chapters" } else { "Chapters" },
                    open,
                    state,
                    move |s| s.expanded = Some(!open),
                )
                .ghost()
                .debug_selector(|| "chapter-toggle".into()),
            );
            if open {
                body = body.child(
                    row().gap_1().children(
                        self.chapters
                            .into_iter()
                            .enumerate()
                            .filter(|(_, (t, _))| *t <= MAX_SECONDS)
                            .map(|(i, (t, title))| {
                                let target = player.clone();
                                let state = state.clone();
                                let video = id.clone();
                                Button::new(("moment", i))
                                    .small()
                                    .max_w_full()
                                    .label(format!("{} {title}", timestamp(t)).trim().to_string())
                                    .when(t == selected, |b| b.bg(rgb(hig::SELECTED)))
                                    .debug_selector(move || format!("chapter-{t}"))
                                    .on_click(move |_, w, cx| {
                                        cx.stop_propagation();
                                        state.update(cx, |s, cx| {
                                            s.cursor = Some(t as usize);
                                            cx.notify()
                                        });
                                        if target.read(cx).open {
                                            target.update(cx, |p, cx| {
                                                p.start(&video, t, w, cx);
                                                cx.notify()
                                            });
                                        }
                                    })
                            }),
                    ),
                );
            }
        }
        if let Some(reply) = reply {
            let reply = reply.clone();
            let target = player.clone();
            let name = self.title.unwrap_or(self.publisher);
            actions = actions.child(
                Button::new("ask-moment")
                    .small()
                    .ghost()
                    .label("Ask about this moment")
                    .debug_selector(|| "ask-moment".into())
                    .tooltip("Add the current time and video link to your draft")
                    .on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        let p = target.read(cx);
                        let time = p.time();
                        let fallback = p.open && time.is_none();
                        let at = time.unwrap_or(selected);
                        let title = format!("{} · {name}", timestamp(at));
                        let body = format!("{title}\n{}", moment_url(&id, at));
                        reply.update_draft(w, cx, |d, _, _, _| {
                            if d.add_excerpt(&title, &body) && fallback {
                                d.notice = Some(
                                    "Player time unavailable. Added the selected start time."
                                        .into(),
                                );
                            }
                        });
                    }),
            );
        }
        if playing {
            actions = actions.child(
                Button::new("close-player")
                    .small()
                    .ghost()
                    .label("Close player")
                    .on_click(move |_, _, cx| {
                        player.update(cx, |p, cx| {
                            *p = Player::default();
                            cx.notify()
                        })
                    }),
            );
        }
        body.child(actions)
    }
}

#[cfg(test)]
#[test]
fn frame_accepts_only_a_video_identifier_and_bounded_time() {
    assert!(player_document("abcdefghij'", 1).is_none());
    assert!(player_document("abcdefghijk", i64::MAX).is_none());
    let doc = player_document("a_bc-def123", 78).unwrap();
    assert!(doc.contains("youtube-nocookie.com/embed/a_bc-def123?start=78"));
    assert!(!doc.contains("allow-top-navigation"));
}
