use super::*;
use crate::shell::style as hig;
use vesper_client_api::generated::schemas::{ChatSuggestion, ChatSuggestionIcon as IconKind};
use vesper_client_scenes::character::ScCharacterState;

pub(super) const COLUMN: f32 = 768.;

#[derive(Default)]
pub(in crate::shell) struct Starters {
    epoch: u64,
    space: Option<String>,
    request: u64,
    items: Vec<ChatSuggestion>,
}

fn glyph(icon: &IconKind) -> (Glyph, u32) {
    match icon {
        IconKind::Layout => (Glyph::LayoutDashboard, hig::BLUE),
        IconKind::Branch => (Glyph::GitBranch, hig::GREEN),
        IconKind::Code => (Glyph::CodeXml, hig::ORANGE),
        IconKind::Terminal => (Glyph::Terminal, hig::ORANGE),
        IconKind::Edit => (Glyph::Pencil, hig::PINK),
        IconKind::Wiki => (Glyph::BookOpen, hig::VIOLET),
        IconKind::Agents => (Glyph::Users, hig::BLUE),
        IconKind::Search => (Glyph::Search, hig::GREEN),
        IconKind::Graph => (Glyph::Network, hig::VIOLET),
        IconKind::Bulb => (Glyph::Lightbulb, hig::ORANGE),
        IconKind::Dice => (Glyph::Dices, hig::GREEN),
        IconKind::Gamepad => (Glyph::Gamepad2, hig::ORANGE),
        IconKind::Compass => (Glyph::Compass, hig::BLUE),
        IconKind::Dumbbell => (Glyph::Dumbbell, hig::GREEN),
        IconKind::Film => (Glyph::Film, hig::PINK),
        IconKind::Gear => (Glyph::Settings, hig::GREEN),
        IconKind::Msg | IconKind::Unknown(_) => (Glyph::MessageSquare, hig::BLUE),
    }
}

impl Document {
    fn starters(&self, epoch: u64) -> &[ChatSuggestion] {
        if self.options.temporary
            || self.extra["temporary"] == true
            || self.starters.epoch != epoch
            || self.starters.space != self.space_id
        {
            return &[];
        }
        &self.starters.items
    }

    pub(in crate::shell) fn start_screen(&self) -> bool {
        self.route.is_none()
            && self.existing.is_none()
            && !self.deleted
            && !self.archived
            && self.outgoing.is_none()
            && self.page.messages.is_empty()
            && self
                .session
                .as_ref()
                .is_none_or(|s| !s.busy && s.partial.is_none() && s.proposal.is_none())
    }
}

impl Workspace {
    // Read the precomputed batch on entry. Opening the editor never waits on
    // the network. Re-entering the draft retries an unavailable endpoint.
    pub(in crate::shell) fn refresh_starters(
        &mut self,
        index: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let d = &mut self.pages[index];
        if self.client.is_none()
            || !d.start_screen()
            || d.options.temporary
            || d.extra["temporary"] == true
        {
            return;
        }
        let mut path = "/api/v1/chat-suggestions".to_owned();
        if let Some(space) = &d.space_id {
            let Ok(id) = uuid::Uuid::parse_str(space) else {
                return;
            };
            path.push_str(&format!("?space_id={id}"));
        }
        d.starters.request += 1;
        let request = d.starters.request;
        let editor = d.editor.entity_id();
        let space = d.space_id.clone();
        self.request(
            vesper_transport::Method::GET,
            path,
            None,
            w,
            cx,
            move |ws, result, _, _| {
                let Some(d) = ws.pages.get_mut(index) else {
                    return;
                };
                if d.editor.entity_id() != editor
                    || d.starters.request != request
                    || d.space_id != space
                    || !d.start_screen()
                {
                    return;
                }
                let items = result
                    .ok()
                    .and_then(|mut data| data["suggestions"].as_array_mut().map(std::mem::take))
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|item| serde_json::from_value::<ChatSuggestion>(item).ok())
                    .filter(|s| {
                        !s.title.trim().is_empty()
                            && !s.prompt.trim().is_empty()
                            && !s.detail.trim().is_empty()
                    })
                    .take(3)
                    .collect();
                d.starters = Starters {
                    epoch: ws.account.epoch,
                    space,
                    request,
                    items,
                };
            },
        );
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
        let scale = self.interface_scale;
        let narrow = small || self.pane_width <= 620. * scale || scale > 1.25;
        let starters = d.starters(self.account.epoch);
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
                    .relative()
                    .size(px(48.))
                    .rounded_full()
                    .bg(rgb(hig::SELECTED))
                    .border_1()
                    .border_color(rgb(hig::VIOLET))
                    .child(character::sized_portrait(
                        index,
                        &name,
                        persona,
                        ScCharacterState::Idle,
                        46.,
                    ))
                    .child(
                        div()
                            .absolute()
                            .right(px(-8.))
                            .top(px(-5.))
                            .p(px(3.))
                            .bg(rgb(BG))
                            .rounded_full()
                            .child(style::icon(Glyph::Sparkles, hig::BLUE, 17.)),
                    ),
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
            .max_w(px(COLUMN))
            .gap(px(10.))
            .when(narrow, |v| v.flex_col())
            .children(starters.iter().enumerate().map(|(n, s)| {
                let title = s.title.clone();
                let body = div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .text_size(rems(13. / 16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .whitespace_normal()
                            .line_clamp(2)
                            .text_ellipsis()
                            .child(title.clone()),
                    )
                    .child(
                        div()
                            .text_size(rems(12. / 16.))
                            .text_color(rgb(if self.hub.appearance.contrast {
                                TEXT
                            } else {
                                hig::SOFT
                            }))
                            .whitespace_normal()
                            .line_clamp(2)
                            .text_ellipsis()
                            .child(s.detail.clone()),
                    );
                let arrow = style::icon(Glyph::ArrowUpRight, style::SOFT, 15.);
                let (icon, color) = glyph(&s.icon);
                let glyph = style::tile(icon, color, 29.);
                let prompt = s.prompt.clone();
                Button::new(("starter", n))
                    .ghost()
                    .min_w_0()
                    .debug_selector(move || format!("starter-{n}"))
                    .accessibility_label(format!("{title}. {}", s.detail))
                    .tab_stop(true)
                    .tooltip(format!("{title} · {}\n{prompt}", s.detail))
                    .rounded(px(13.))
                    .border_1()
                    .border_color(rgb(if self.hub.appearance.contrast {
                        MUTED
                    } else {
                        BORDER
                    }))
                    .p(px(13.))
                    .h_auto()
                    .when(narrow, |v| v.w_full().min_h(px(68. * scale.max(1.))))
                    .when(!narrow, |v| {
                        v.flex_1().min_h(px(119. * scale.max(1.))).max_w(px(
                            if starters.len() == 1 {
                                320.
                            } else {
                                (COLUMN - 20.) / 3.
                            },
                        ))
                    })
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
            .when(!starters.is_empty(), |v| {
                v.child(div().w_full().px_6().flex().justify_center().child(prompts))
            });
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
mod tests {
    use super::*;
    use serde_json::json;

    #[gpui::test]
    fn starters_recover_and_append_without_sending_for_every_harness(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        for group in crate::live::chat_catalog_fixture().as_array().unwrap() {
            let harness = group["harness"].as_str().unwrap();
            let mut view = None;
            let handle = cx.open_window(size(px(1280.), px(825.)), |w, cx| {
                let ws = cx.new(|cx| Workspace::new(w, cx));
                let mut failed = false;
                let client = crate::live::documents_fixture_result(cx,move |method,path,_| {
                    assert_eq!(method, vesper_transport::Method::GET);
                    assert_eq!(path, "/api/v1/chat-suggestions");
                    if !failed {
                        failed = true;
                        return Err("Unavailable");
                    }
                    Ok(json!({"suggestions":[null,
                        {"title":"Edit chapter two","detail":"Manuscript · Draft","prompt":"Try a new opening.","icon":"edit"},
                        {"title":"Revise the ending","detail":"Manuscript · Draft","prompt":"Edit the ending.","icon":"wiki"},
                        {"title":"Check pacing","detail":"Manuscript · Draft","prompt":"Check the pacing.","icon":"bulb"},
                        {"title":"Extra","detail":"Draft","prompt":"Fourth","icon":"msg"}]}))
                }, |_| vec![]);
                ws.update(cx,|s,cx|{
                    s.client=Some(client);
                    s.models=crate::live::chat_catalog_fixture();
                    s.open_chat(w,cx);
                    let d=&mut s.pages[s.nav.current()];
                    d.options.harness=Some(harness.into());
                    d.options.model=Some("shared-model".into());
                    d.editor.update(cx,|state,cx|state.set_value("Draft",w,cx));
                });
                view=Some(ws.clone());
                gpui_component::Root::new(ws,w,cx)
            });
            let view = view.unwrap();
            let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
            ui.run_until_parked();
            assert!(ui.debug_bounds("starter-0").is_none());
            assert!(ui.debug_bounds("composer").is_some());
            ui.update(|w, cx| view.update(cx, |s, cx| s.focus_document(w, cx)));
            ui.run_until_parked();
            let first = ui.debug_bounds("starter-0").unwrap();
            assert_eq!(
                first.origin.y,
                ui.debug_bounds("starter-2").unwrap().origin.y
            );
            assert!(ui.debug_bounds("starter-3").is_none());
            ui.simulate_click(first.center(), Default::default());
            ui.run_until_parked();
            ui.update(|w, cx| {
                let ws = view.read(cx);
                let d = &ws.pages[ws.nav.current()];
                assert_eq!(d.editor.read(cx).value(), "Draft\n\nTry a new opening.");
                assert!(d.editor.focus_handle(cx).is_focused(w));
                assert_eq!(d.options.harness.as_deref(), Some(harness));
                assert!(d.page.messages.is_empty() && d.outgoing.is_none());
            });
            let clear = ui.debug_bounds("clear-starter-draft").unwrap();
            ui.simulate_click(clear.center(), Default::default());
            ui.run_until_parked();
            ui.read(|cx| {
                let ws = view.read(cx);
                assert!(
                    ws.pages[ws.nav.current()]
                        .editor
                        .read(cx)
                        .value()
                        .is_empty()
                );
            });
        }
    }

    #[gpui::test]
    fn starters_stack_and_never_cross_scope(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut view = None;
        let space = uuid::Uuid::new_v4().to_string();
        let handle=cx.open_window(size(px(760.),px(900.)),|w,cx|{
            let ws=cx.new(|cx|Workspace::new(w,cx));
            let path=format!("/api/v1/chat-suggestions?space_id={space}");
            let (client,_)=crate::live::space_fixture_with(cx,move |p|{
                assert_eq!(p,path);
                json!({"suggestions":[
                    {"title":"Check pacing","detail":"Chapter two","prompt":"Check the pacing.","icon":"edit"},
                    {"title":"Choose a title","detail":"Chapter two","prompt":"Suggest titles.","icon":"wiki"}]})
            });
            ws.update(cx,|s,cx|{
                s.hub.appearance.contrast=true;
                s.hub.appearance.still=true;
                s.change_appearance(json!({"appearance":{"mode":"light","textSize":"xxxlarge"}}),w,cx);
                s.client=Some(client);
                s.new_in_space(Some(space),w,cx);
            });
            view=Some(ws.clone());
            gpui_component::Root::new(ws,w,cx)
        });
        let view = view.unwrap();
        let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        let first = ui.debug_bounds("starter-0").unwrap();
        let second = ui.debug_bounds("starter-1").unwrap();
        assert!(first.bottom() <= second.top());
        assert!(ui.debug_bounds("starter-2").is_none());
        ui.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let d = &mut ws.pages[ws.nav.current()];
                assert_eq!(ws.interface_scale, 1.75);
                assert!(d.starters(ws.account.epoch + 1).is_empty());
                d.options.temporary = true;
                assert!(d.starters(ws.account.epoch).is_empty());
                d.options.temporary = false;
                d.space_id = None;
                cx.notify();
            })
        });
        ui.run_until_parked();
        assert!(ui.debug_bounds("starter-0").is_none());
    }
}
