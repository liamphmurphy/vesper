use super::*;
use crate::shell::style as hig;
use vesper_client_scenes::character::ScCharacterState;

struct Starter {
    icon: Glyph,
    color: u32,
    title: &'static str,
    detail: String,
    prompt: String,
}

impl Workspace {
    // Use only titles already visible in this conversation's scope. Never
    // include message text, private drafts or a different Space's history.
    fn starters(&self, index: usize) -> [Starter; 3] {
        let draft = &self.pages[index];
        let recent = self
            .pages
            .iter()
            .enumerate()
            .filter(|(i, d)| {
                *i != index
                    && d.route.is_none()
                    && d.space_id == draft.space_id
                    && d.existing.is_some()
                    && !d.archived
                    && !d.deleted
                    && !d.options.temporary
                    && d.extra["temporary"] != true
                    && !d.page.title.trim().is_empty()
                    && !matches!(d.page.title.as_str(), "New chat" | "Untitled Chat")
            })
            .max_by_key(|(i, d)| (d.last_activity, *i))
            .map(|(_, d)| d);
        let topic = recent
            .map(|d| {
                d.page
                    .title
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .filter(|t| t.chars().count() <= 120);
        let repo = draft
            .options
            .repo
            .as_deref()
            .or_else(|| recent?.current_repo.as_deref())
            .and_then(|url| self.repos.iter().find(|r| r.url == url || r.name == url))
            .map(|repo| repo.name.trim())
            .filter(|s| !s.is_empty());
        let space = draft
            .space_id
            .as_ref()
            .and_then(|id| self.spaces.iter().find(|s| &s.id == id));
        let first = if let Some(title) = topic {
            Starter {
                icon: Glyph::Clock,
                color: style::BLUE,
                title: "Pick up where I left off",
                prompt: format!(
                    "Find my recent chat titled “{title}”. What did we decide, and what’s the next step?"
                ),
                detail: title,
            }
        } else {
            Starter {
                icon: Glyph::Lightbulb,
                color: style::BLUE,
                title: "Think it through",
                detail: "Explore a decision".into(),
                prompt: "Help me weigh a decision. Ask me what matters most before recommending an option."
                    .into(),
            }
        };
        let second = if let Some(space) = space {
            Starter {
                icon: Glyph::Layers,
                color: style::VIOLET,
                title: "Catch me up",
                detail: space.name.clone(),
                prompt: format!(
                    "Summarize recent activity in the “{}” Space and flag anything waiting on me.",
                    space.name
                ),
            }
        } else if let Some(repo) = repo {
            Starter {
                icon: Glyph::GitBranch,
                color: style::VIOLET,
                title: "Review recent changes",
                detail: repo.into(),
                prompt: format!(
                    "Review the latest changes in {repo}. Which parts should I test first, and why?"
                ),
            }
        } else {
            Starter {
                icon: Glyph::BookOpen,
                color: style::VIOLET,
                title: "Connect my notes",
                detail: "Recent Knowledge pages".into(),
                prompt: "Look through my recent Knowledge notes. Which ideas connect and what questions are still open?"
                    .into(),
            }
        };
        let plan = Starter {
            icon: Glyph::Calendar,
            color: style::ORANGE,
            title: "Plan my day",
            detail: "Calendar and reminders".into(),
            prompt: "Look at today’s calendar and reminders. Suggest three priorities and a realistic time for each."
                .into(),
        };
        [first, second, plan]
    }

    pub(in crate::shell) fn chat_start(
        &self,
        index: usize,
        small: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let d = &self.pages[index];
        let name = d.speaker(self.account.demo);
        let persona = self.portraits.get(&name).unwrap_or(&Value::Null);
        let greeting = self
            .account
            .name
            .split_whitespace()
            .next()
            .filter(|s| s.chars().count() <= 18 && !s.contains('@'))
            .map(|first| format!("What’s on your mind, {first}?"))
            .unwrap_or_else(|| "What’s on your mind?".into());
        let narrow = small || self.pane_width < 680.;
        let intro = div()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .mb(px(24.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(style::icon(Glyph::Sparkles, style::VIOLET, 15.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(62.))
                            .rounded_full()
                            .bg(rgb(hig::SELECTED))
                            .border_1()
                            .border_color(rgb(crate::shell::BORDER))
                            .child(character::sized_portrait(
                                index,
                                &name,
                                persona,
                                ScCharacterState::Idle,
                                46.,
                            )),
                    )
                    .child(style::icon(Glyph::Sparkles, style::BLUE, 15.)),
            )
            .child(
                div()
                    .text_center()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(if narrow { 23. } else { 28. }))
                    .child(greeting),
            )
            .when(
                self.client.is_some()
                    && (self.account.needs_setup
                        || !self
                            .models
                            .as_array()
                            .is_some_and(|m| m.iter().any(|g| g["available"] == true))),
                |v| {
                    v.child(
                        Button::new("new-chat-setup")
                            .primary()
                            .label("Set up Vesper · Connect a model…")
                            .on_click(
                                cx.listener(move |s, _, w, cx| s.welcome_setup(index, w, cx)),
                            ),
                    )
                },
            );
        let prompts = div()
            .flex()
            .w_full()
            .max_w(px(768.))
            .gap(px(10.))
            .when(narrow, |v| v.flex_col())
            .children(self.starters(index).into_iter().enumerate().map(|(n, s)| {
                let title = s.title;
                let body = div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(MUTED))
                            .truncate()
                            .child(s.detail),
                    );
                let arrow = style::icon(Glyph::ArrowUpRight, style::SOFT, 14.);
                let glyph = style::tile(s.icon, s.color, 29.);
                let prompt = s.prompt;
                Button::new(("starter", n))
                    .ghost()
                    .min_w_0()
                    .debug_selector(move || format!("starter-{n}"))
                    .accessibility_label(format!("{title}. {prompt}"))
                    .tooltip(prompt.clone())
                    .rounded(px(13.))
                    .border_1()
                    .border_color(rgb(hig::LINE))
                    .bg(rgb(crate::shell::SURFACE))
                    .when(narrow, |v| v.w_full().h(px(58.)))
                    .when(!narrow, |v| v.flex_1().h(px(108.)))
                    .child(if narrow {
                        div()
                            .flex()
                            .items_center()
                            .w_full()
                            .gap_3()
                            .child(glyph)
                            .child(body.flex_1())
                            .child(arrow)
                    } else {
                        div()
                            .flex()
                            .flex_col()
                            .w_full()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(glyph)
                                    .child(arrow),
                            )
                            .child(body)
                    })
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        ws.pages[index].editor.update(cx, |state, cx| {
                            // Keep the existing draft, even if text is selected.
                            let old = state.value();
                            let value = if old.trim().is_empty() {
                                prompt.clone()
                            } else {
                                format!("{old}\n\n{prompt}")
                            };
                            state.set_value(value, w, cx);
                            state.focus(w, cx);
                        });
                    }))
            }));
        let content = div()
            .w_full()
            .min_h(relative(1.))
            .flex()
            .flex_col()
            .items_center()
            .py_5()
            .justify_center()
            .child(intro)
            .child(self.live_voice_bar(index, cx))
            .child(self.rail(index, cx))
            .child(self.composer(index, small, cx))
            .child(div().w_full().px_6().flex().justify_center().child(prompts));
        div().flex().flex_col().flex_1().min_h_0().child(
            div()
                .id(("start-chat", index))
                .size_full()
                .overflow_y_scroll()
                .child(content),
        )
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn a_starter_uses_only_personal_context_and_edits_without_sending(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1280.), px(760.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.pages[0].existing = Some("recent".into());
            s.pages[0].page.title = "Feature review".into();
            s.open_chat(w, cx);
            let i = s.nav.current();
            s.pages[i].session = Some(Session::fixture());
            assert!(s.starters(i)[0].prompt.contains("Feature review"));
            s.pages[0].space_id = Some("other".into());
            assert!(!s.starters(i)[0].prompt.contains("Feature review"));
            s.pages[0].space_id = None;
            s.pages[0].options.temporary = true;
            assert!(!s.starters(i)[0].prompt.contains("Feature review"));
            s.pages[0].options.temporary = false;
            s.pages[i]
                .editor
                .update(cx, |state, cx| state.set_value("Draft", w, cx));
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let view = view.unwrap();
    let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
    visual.run_until_parked();
    let composer = visual.debug_bounds("composer").unwrap();
    assert!((f32::from(composer.center().y) - 425.).abs() < 50.);
    let card = visual.debug_bounds("starter-0").unwrap();
    visual.simulate_click(card.center(), Default::default());
    visual.run_until_parked();
    visual.read(|cx| {
        let ws = view.read(cx);
        let d = &ws.pages[ws.nav.current()];
        let value = d.editor.read(cx).value();
        assert!(value.starts_with("Draft"));
        assert!(value.contains("Feature review"));
        assert!(d.page.messages.is_empty());
    });
}
