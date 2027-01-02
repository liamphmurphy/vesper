use super::*;
use crate::shell::style as hig;
mod agent_mode;
mod commands;
mod context;
pub(super) mod excerpts;
mod models;
mod modes;
pub(super) use modes::Mode;
pub(super) mod paste;
mod people;
pub(super) mod start;
pub(super) use context::ContextPicker;
use gpui_component::Icon;
use gpui_component::input::{Escape, IndentInline, MoveDown, MoveUp, OutdentInline};
use gpui_kit_assets::IconName as Glyph;
use std::path::PathBuf;

#[derive(IntoElement)]
struct ComposerPanel {
    panel: gpui::Stateful<Div>,
    editor: FocusHandle,
}

impl RenderOnce for ComposerPanel {
    fn render(self, w: &mut Window, _: &mut App) -> impl IntoElement {
        let focused = self.editor.is_focused(w);
        self.panel
            .when(focused, |v| v.border_color(rgb(hig::BLUE)).shadow_lg())
    }
}

#[derive(Clone)]
enum Choice {
    Persona(Option<String>, String),
    Repo(Option<String>),
    Research,
    Temporary,
    Attach,
}
impl Document {
    /// Who answers next: the server's routed speaker for a saved chat (the
    /// persona last @mentioned or handed the conversation), else the chat's
    /// persona.
    pub(super) fn speaker(&self, demo: bool) -> String {
        let routed = self
            .existing
            .as_ref()
            .and_then(|_| self.extra["speaker"]["name"].as_str())
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
        routed
            .or_else(|| self.persona.clone())
            .or_else(|| self.fallback_persona.clone())
            .unwrap_or_else(|| {
                if self.session.is_none() && self.existing.is_none() {
                    "Judy"
                } else if demo {
                    "Nova"
                } else {
                    "Assistant"
                }
                .into()
            })
    }
    pub(super) fn add_files(&mut self, paths: Vec<PathBuf>) {
        for path in paths {
            if self
                .options
                .files
                .iter()
                .any(|file| matches!(file, crate::live::Attachment::File(p) if p==&path))
            {
                continue;
            }
            if self.options.files.len() + self.pasting >= 5 {
                self.notice = Some("Attach up to five files per message".into());
                break;
            }
            self.options.files.push(crate::live::Attachment::File(path));
        }
    }
}

impl Workspace {
    fn pick(&mut self, i: usize, choice: &Choice, w: &mut Window, cx: &mut Context<Self>) {
        let d = &mut self.pages[i];
        match choice {
            Choice::Persona(id, name) if d.existing.is_none() => {
                d.options.persona = id.clone();
                d.persona = id.as_ref().map(|_| name.clone());
                let label = format!("Message {}…", d.speaker(self.account.demo));
                if d.route != Some(Route::Home) {
                    d.editor.update(cx, |s, cx| s.set_placeholder(label, w, cx));
                }
            }
            Choice::Repo(repo) if d.existing.is_none() => d.options.repo = repo.clone(),
            Choice::Research => d.options.research = !d.options.research,
            Choice::Temporary if d.existing.is_none() => d.options.temporary = !d.options.temporary,
            Choice::Attach => {
                let editor = d.editor.entity_id();
                let paths = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: true,
                    prompt: Some("Attach".into()),
                });
                cx.spawn_in(w, async move |this, cx| {
                    if let Ok(Ok(Some(files))) = paths.await {
                        let _ = this.update_in(cx, |this, _, cx| {
                            if let Some(d) = this.pages.get_mut(i)
                                && d.editor.entity_id() == editor
                                && !d.deleted
                                && !d.archived
                                && !d.editing
                            {
                                d.add_files(files);
                                cx.notify();
                            }
                        });
                    }
                })
                .detach();
            }
            _ => {}
        }
        if matches!(
            choice,
            Choice::Persona(..) | Choice::Repo(_) | Choice::Temporary
        ) {
            d.refresh_preparation();
        }
        d.editor.update(cx, |s, cx| s.focus(w, cx));
        if matches!(choice, Choice::Temporary) && !d.options.temporary {
            self.refresh_starters(i, w, cx);
        }
        cx.notify();
    }

    /// Research and temporary modes as removable chips above the draft, so an
    /// active mode is visible and one click turns it off.
    fn mode_chips(&self, i: usize, cx: &Context<Self>) -> Div {
        let d = &self.pages[i];
        let modes = [
            (
                d.options.research,
                true,
                "Research",
                Glyph::Globe,
                Choice::Research,
            ),
            (
                d.options.temporary,
                // A sent chat can't stop being temporary; show it, without ×.
                d.existing.is_none(),
                "Temporary chat",
                Glyph::Clock,
                Choice::Temporary,
            ),
        ];
        div().flex().flex_wrap().gap_1().pb_1().children(
            modes
                .into_iter()
                .filter(|(on, ..)| *on)
                .map(|(_, removable, label, glyph, choice)| {
                    let research = matches!(choice, Choice::Research);
                    let tint = if research { hig::BLUE } else { MUTED };
                    Button::new(("composer-mode", research as usize))
                        .debug_selector(move || format!("composer-mode-{label}"))
                        .small()
                        .ghost()
                        .rounded_full()
                        .h(px(24.))
                        .px_2()
                        .gap_1()
                        .bg(rgb(if research { hig::SELECTED } else { hig::HOVER }))
                        .text_color(rgb(tint))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(hig::icon(glyph, tint, 13.))
                        .child(label)
                        .when(removable, |b| {
                            b.child(hig::icon(Glyph::X, MUTED, 12.))
                                .accessibility_label(format!("Turn off {label}"))
                                .tooltip(format!("Turn off {label}"))
                                .on_click(
                                    cx.listener(move |ws, _, w, cx| ws.pick(i, &choice, w, cx)),
                                )
                        })
                        .when(!removable, |b| b.accessibility_label(label))
                }),
        )
    }

    fn picker(
        &self,
        i: usize,
        button: Button,
        items: Vec<(String, Choice)>,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let view = cx.weak_entity();
        let still = self.hub.appearance.still || cx.reduce_motion();
        let selected = self.pages[i].options.persona.clone();
        let repo = self.pages[i].options.repo.clone();
        if items.is_empty() {
            return button.disabled(true).opacity(1.).into_any_element();
        }
        let title = match items[0].1 {
            Choice::Persona(..) => "Persona",
            Choice::Repo(_) => "Repository",
            _ => "Attach or configure",
        };
        let research = self.pages[i].options.research;
        let temporary = self.pages[i].options.temporary;
        let button = button.debug_selector(move || format!("composer-{title}"));
        bubble::popup((title, i), true, button, still, move |state, w, _| {
            let mut list = div()
                .id("choices")
                .max_h((w.viewport_size().height - px(220.)).clamp(px(80.), px(322.)))
                .overflow_y_scroll();
            for (n, (label, choice)) in items.into_iter().enumerate() {
                let view = view.clone();
                let popup = state.clone();
                let (active, glyph) = match &choice {
                    Choice::Persona(id, _) => (*id == selected, Glyph::User),
                    Choice::Repo(url) => (*url == repo, Glyph::GitBranch),
                    Choice::Attach => (false, Glyph::Paperclip),
                    Choice::Research => (research, Glyph::Globe),
                    Choice::Temporary => (temporary, Glyph::Clock),
                };
                let persona = matches!(choice, Choice::Persona(Some(_), _));
                let row = Button::new(("composer-choice", n))
                    .debug_selector(move || format!("choice-{title}-{n}"))
                    .small()
                    .ghost()
                    .w_full()
                    .h(px(34.))
                    .rounded(px(9.))
                    .justify_start()
                    .accessibility_label(label.clone())
                    .tooltip(label.clone())
                    .when(active, |v| {
                        v.bg(rgb(hig::SELECTED)).text_color(rgb(hig::BLUE))
                    })
                    .when(persona, |v| v.child(character::badge(&label, &Value::Null)))
                    .when(!persona, |v| {
                        v.child(hig::icon(
                            glyph,
                            if active { hig::BLUE } else { MUTED },
                            16.,
                        ))
                    })
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .when(active, |v| v.child(hig::icon(Glyph::Check, hig::BLUE, 14.)))
                    .on_click(move |_, w, cx| {
                        bubble::dismiss(&popup, w, cx);
                        let _ = view.update(cx, |this, cx| this.pick(i, &choice, w, cx));
                    });
                list = list.child(row);
            }
            div()
                .w(px(236.))
                .child(bubble::header(title, state))
                .child(list)
        })
        .into_any_element()
    }

    pub(super) fn stop_button(&self, i: usize, cx: &Context<Self>) -> Button {
        let doc = &self.pages[i];
        let stopping = doc.interruptions.stopping();
        Button::new("stop")
            .ghost()
            .with_size(px(30.))
            .debug_selector(|| "stop-turn".into())
            .tooltip(if doc.pending_send() {
                "Cancel send"
            } else {
                "Stop response"
            })
            .rounded_full()
            .size(px(30.))
            .p_0()
            .bg(rgb(style::NEGATIVE))
            .border_1()
            .border_color(rgb(style::RED).opacity(0.4))
            .child(div().size(px(9.)).rounded(px(2.)).bg(rgb(style::RED)))
            .accessibility_label(if doc.pending_send() {
                "Cancel send"
            } else {
                "Stop turn"
            })
            .disabled(if doc.pending_send() {
                !doc.outgoing
                    .as_ref()
                    .is_some_and(outgoing::Outgoing::can_cancel)
            } else {
                doc.existing.is_none() || doc.mutating || stopping
            })
            .on_click(cx.listener(move |this, _, w, cx| this.intervene(i, "cancel", w, cx)))
    }

    pub(super) fn composer_bar(
        &self,
        i: usize,
        small: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let doc = &self.pages[i];
        let personal = self.personal_chat_view(i);
        let start = doc.start_screen() && !self.is_inline_draft(i);
        let compact = small || self.pane_width < 640. * self.interface_scale;
        let opts = &doc.options;
        let home = doc.route == Some(Route::Home);
        let chat = doc.session.as_ref();
        let busy = chat.is_some_and(|s| s.busy);
        let draft = doc.editor.read(cx).value();
        let stopping = doc.interruptions.stopping() && !doc.pending_send();
        let blocked = draft.trim().is_empty()
            || doc.mutating
            || stopping
            || doc.pasting > 0
            || doc.editor.read(cx).is_composing();
        let locked =
            chat.is_some_and(|s| !s.ready() || s.proposal.is_some()) || doc.archived || doc.deleted;
        let speaker = if home {
            self.personas
                .iter()
                .find(|p| Some(&p.id) == opts.persona.as_ref())
                .map(|p| p.name.clone())
                .unwrap_or_else(|| self.default_name().to_owned())
        } else {
            doc.speaker(self.account.demo)
        };
        let mut add = vec![];
        if home {
            add.push(("Attach files…".into(), Choice::Attach));
        } else if busy && !doc.editing && !doc.archived && !doc.deleted {
            add.push(("Attach to next message…".into(), Choice::Attach));
        } else if chat.is_some() && !busy {
            if !doc.editing {
                add.push(("Attach files…".into(), Choice::Attach));
                add.push((
                    if opts.research {
                        "Disable research"
                    } else {
                        "Research"
                    }
                    .into(),
                    Choice::Research,
                ));
            }
            if doc.existing.is_none() {
                add.push((
                    if opts.temporary {
                        "Keep this chat"
                    } else {
                        "Temporary chat"
                    }
                    .into(),
                    Choice::Temporary,
                ));
            }
        }
        let mut people = vec![];
        if doc.existing.is_none() && (home || chat.is_some()) {
            people.push((
                format!(
                    "Default · {}",
                    doc.fallback_persona
                        .as_deref()
                        .unwrap_or(self.default_name())
                ),
                Choice::Persona(None, String::new()),
            ));
            people.extend(
                self.personas
                    .iter()
                    .filter(|p| !self.hidden_personas.contains(&p.id))
                    .map(|p| {
                        (
                            p.name.clone(),
                            Choice::Persona(Some(p.id.clone()), p.name.clone()),
                        )
                    }),
            );
        }
        let mut repos = vec![];
        if doc.existing.is_none() && (home || chat.is_some()) {
            repos.push(("Default repository".into(), Choice::Repo(None)));
            repos.extend(
                self.repos
                    .iter()
                    .filter(|r| !r.url.is_empty())
                    .map(|r| (r.name.clone(), Choice::Repo(Some(r.url.clone())))),
            );
        }
        let repository = opts
            .repo
            .as_ref()
            .or(doc.current_repo.as_ref())
            .and_then(|s| s.rsplit('/').next())
            .map(|s| s.strip_suffix(".git").unwrap_or(s))
            .unwrap_or("Repository");
        let button = |id: &'static str| {
            Button::new(id)
                .ghost()
                .small()
                .accessibility_label(id)
                .tooltip(id)
        };
        let abbreviated = |s: &str| {
            let limit = if small { 9 } else { 12 };
            let mut label = s.chars().take(limit).collect::<String>();
            if s.chars().nth(limit).is_some() {
                label.pop();
                label.push('…');
            }
            label
        };
        let portrait = doc
            .meta
            .iter()
            .rev()
            .map(|m| &m["persona"])
            .find(|p| {
                p["name"] == speaker
                    && (p["character_svg"].is_string() || doc.extra["persona"].is_null())
            })
            .or_else(|| (doc.extra["persona"]["name"] == speaker).then_some(&doc.extra["persona"]))
            .unwrap_or_else(|| self.portraits.get(&speaker).unwrap_or(&Value::Null));
        let text = |label: String| {
            div()
                .text_color(rgb(MUTED))
                .font_weight(FontWeight::MEDIUM)
                .text_size(rems(0.8125))
                .child(label)
        };
        let chevron = || {
            Icon::new(IconName::ChevronDown)
                .size(px(12.))
                .text_color(rgb(MUTED))
        };
        let persona = button("Persona")
            .when(!personal || start, |b| {
                b.child(character::badge(&speaker, portrait))
            })
            .child(text(abbreviated(&speaker)).when(personal, |v| {
                v.text_color(rgb(TEXT)).font_weight(FontWeight::SEMIBOLD)
            }))
            .when(!people.is_empty(), |b| b.child(chevron()));
        let repo = button("Repository")
            .child(
                Icon::new(Glyph::GitBranch)
                    .text_color(rgb(MUTED))
                    .size(px(14.)),
            )
            .tooltip(format!("Repository · {repository}"))
            .when(!compact, |b| b.child(text(abbreviated(repository))))
            .when(!repos.is_empty(), |b| b.child(chevron()));
        let show_repo = (!home && !personal)
            || (!repos.is_empty() && (!self.repos.is_empty() || opts.repo.is_some()));
        let mut repo = Some(self.picker(i, repo, repos, cx));
        let leading = div()
            .flex()
            .items_center()
            .gap_1()
            .when(compact, |v| v.w_full())
            .child(
                self.picker(
                    i,
                    button("Attach or configure")
                        .disabled(add.is_empty())
                        .icon(IconName::Plus),
                    add,
                    cx,
                ),
            )
            .child(if doc.is_stream() {
                self.stream_composer_mode(i, cx).into_any_element()
            } else {
                self.picker(i, persona, people, cx).into_any_element()
            })
            .when(busy, |v| {
                v.child(
                    Icon::new(Glyph::CircleDashed)
                        .text_color(rgb(style::VIOLET))
                        .size(px(15.)),
                )
                .child(self.running_model(i))
            })
            .when(compact && !busy && show_repo, |v| {
                v.child(div().flex_1()).child(repo.take().unwrap())
            });
        div()
            .flex()
            .items_center()
            .gap_1()
            .flex_wrap()
            .w_full()
            .justify_end()
            .child(leading)
            .when(!compact && ((!personal && !start) || busy), |v| {
                v.child(div().flex_1())
            })
            .when(!compact && personal && !start && !busy, |v| {
                v.child(div().h(px(18.)).w(px(1.)).bg(rgb(hig::LINE)))
            })
            .when(!busy, |v| {
                v.child(self.model_button(i, compact, cx))
                    .when_some(self.agent_mode_button(i, compact, cx), |v, b| v.child(b))
                    .when(compact || personal || start, |v| v.child(div().flex_1()))
                    .when(!compact && show_repo, |v| v.child(repo.take().unwrap()))
                    .when(start && !draft.is_empty(), |v| {
                        v.child(
                            Button::new("clear-starter-draft")
                                .ghost()
                                .small()
                                .label("Clear")
                                .debug_selector(|| "clear-starter-draft".into())
                                .accessibility_label("Clear message text")
                                .tooltip("Clear message text")
                                .on_click(cx.listener(move |ws, _, w, cx| {
                                    ws.pages[i].editor.update(cx, |editor, cx| {
                                        editor.set_value("", w, cx);
                                        editor.focus(w, cx);
                                    });
                                })),
                        )
                    })
                    .when(!home && !self.is_inline_draft(i), |v| {
                        v.child(self.voice_button(i, cx))
                    })
            })
            .when(busy, |v| {
                v.when_some(self.agent_mode_button(i, compact, cx), |v, b| v.child(b))
            })
            .when(busy && !doc.pending_send(), |v| {
                if personal {
                    v.child(self.personal_mode(i, cx))
                } else {
                    v.child(self.mode_buttons(i, None, cx))
                }
            })
            .when(busy, |v| v.child(self.stop_button(i, cx)))
            .when(!busy || !doc.pending_send(), |v| {
                let label =
                    vesper_client_chat::chat::composer_modes::cc_chat_send_mode_meta(if busy {
                        doc.mode
                    } else {
                        Mode::Send
                    });
                let atm = super::palette::atmosphere(self.hub.appearance.contrast);
                let jewel_ink = super::palette::foreground(atm.jewel_start);
                v.child(
                    Button::new("send")
                        .tooltip(if !busy && doc.is_stream() && doc.stream.task_mode {
                            "Propose background task".to_owned()
                        } else {
                            label.hint.clone()
                        })
                        .debug_selector(|| "composer-send".into())
                        .primary()
                        .with_size(px(30.))
                        .rounded_full()
                        .bg(atm.jewel())
                        .text_color(gpui::rgb(jewel_ink))
                        .icon(
                            Icon::new(IconName::ArrowUp)
                                .size(px(15.))
                                .text_color(gpui::rgb(jewel_ink)),
                        )
                        .accessibility_label(
                            if busy {
                                label.action_label.as_str()
                            } else if doc.editing {
                                "Replace last message"
                            } else if doc.is_stream() && doc.stream.task_mode {
                                "Propose background task"
                            } else if chat.is_some() || home {
                                "Send message"
                            } else {
                                "Add local message"
                            }
                            .to_owned(),
                        )
                        .disabled(
                            (if busy {
                                blocked
                                    || doc.deleted
                                    || doc.archived
                                    || self.mode_issue(i).is_some()
                            } else {
                                locked || (doc.outgoing.is_some() && !doc.editing_unsent())
                            }) || (home && (self.client.is_none() || self.desktop.offline))
                                || doc.pasting > 0
                                || draft.trim().is_empty(),
                        )
                        .on_click(cx.listener(move |this, _, w, cx| {
                            if home {
                                this.send_home(w, cx)
                            } else {
                                this.send(w, cx)
                            }
                        })),
                )
            })
    }

    pub(super) fn composer(
        &self,
        i: usize,
        small: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let doc = &self.pages[i];
        let session = doc.session.as_ref();
        let locked = doc.deleted || doc.archived;
        let editor = doc.editor.clone();
        let inline = self.is_inline_draft(i);
        let personal = self.personal_chat_view(i);
        let start = doc.start_screen() && !inline;
        let column = if start {
            start::COLUMN
        } else {
            self.chat_column(i)
        };
        let editor_height = if start {
            65.
        } else if personal {
            46.
        } else {
            38.
        };
        let runner_banner = self.runner_wait_banner(i, cx);
        let mode_issue = self.mode_issue(i);
        let asides = self.asides_running(i);
        let stream_banner = self.stream_task_mode_banner(i);
        let has_strip = doc.editing_unsent()
            || doc.editing
            || runner_banner.is_some()
            || mode_issue.is_some()
            || asides.is_some()
            || stream_banner.is_some();
        let mode_tint = self.agent_mode_tint(i);
        let panel = div()
            .debug_selector(|| "composer".into())
            .w_full()
            .when(!inline, |v| v.max_w(px(column)).mb(px(16.)))
            .overflow_hidden()
            .rounded(px(if start {
                18.
            } else if personal {
                16.
            } else {
                14.
            }))
            .shadow_sm()
            .bg(rgb(crate::shell::SURFACE))
            .border_1()
            .border_color(rgb(if personal && !self.hub.appearance.contrast {
                hig::LINE
            } else {
                BORDER
            }))
            .id(("composer-panel", i))
            .when(self.model_picker == Some(i), |v| {
                v.border_color(rgb(hig::BLUE))
            })
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, w, cx| {
                let doc = &mut this.pages[i];
                if doc.session.is_some() {
                    if !locked && !doc.editing {
                        doc.add_files(paths.paths().to_vec());
                    }
                } else {
                    let names = paths
                        .paths()
                        .iter()
                        .filter_map(|p| p.file_name())
                        .map(|n| n.to_string_lossy())
                        .collect::<Vec<_>>()
                        .join(", ");
                    editor.update(cx, |s, cx| s.insert(names, w, cx));
                }
                editor.update(cx, |s, cx| s.focus(w, cx));
                cx.notify();
            }))
            .when_some(mode_tint, |v, tint| {
                v.child(div().h(px(2.)).w_full().bg(rgb(tint).opacity(0.65)))
            })
            .when(has_strip, |v| {
                v.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py(px(3.))
                        .bg(rgb(hig::SUNKEN))
                        .border_b_1()
                        .border_color(rgb(hig::LINE))
                        .when(doc.editing_unsent(), |s| {
                            s.child(
                                Button::new("cancel-unsent-edit")
                                    .small()
                                    .ghost()
                                    .label("Editing unsent message · Cancel")
                                    .debug_selector(|| "cancel-unsent-edit".into())
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        this.pages[i].edit_unsent(w, cx)
                                    })),
                            )
                            .child(
                                Button::new("discard-unsent")
                                    .small()
                                    .ghost()
                                    .text_color(rgb(hig::RED))
                                    .label("Discard…")
                                    .disabled(doc.pasting > 0)
                                    .on_click(
                                        cx.listener(move |ws, _, w, cx| {
                                            ws.discard_unsent(i, w, cx)
                                        }),
                                    ),
                            )
                        })
                        .when(doc.editing, |s| {
                            s.child(
                                Button::new("cancel-edit")
                                    .small()
                                    .ghost()
                                    .label("Replacing last turn · Cancel")
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        this.pages[i].editing = false;
                                        this.pages[i]
                                            .editor
                                            .update(cx, |s, cx| s.set_value("", w, cx));
                                        cx.notify();
                                    })),
                            )
                        })
                        .when_some(runner_banner, |s, banner| s.child(banner))
                        .when_some(mode_issue, |s, issue| {
                            s.child(div().text_xs().text_color(rgb(style::ORANGE)).child(issue))
                        })
                        .when_some(asides, |s, note| s.child(note))
                        .when_some(stream_banner, |s, banner| s.child(banner)),
                )
            })
            .child(
                div()
                    .px_3()
                    .py(px(if personal { 10. } else { 7. }))
                    .when(
                        !doc.options.files.is_empty()
                            || !doc.options.context_refs.is_empty()
                            || doc.pasting > 0,
                        |v| v.child(self.attachments(i, cx)),
                    )
                    .when(doc.options.research || doc.options.temporary, |v| {
                        v.child(self.mode_chips(i, cx))
                    })
                    .child(self.suggestions(i, cx))
                    .child(
                        div()
                            .capture_key_down(
                                cx.listener(move |ws, e, w, cx| ws.mode_key(i, None, e, w, cx)),
                            )
                            .capture_action(cx.listener(move |this, _: &MoveUp, w, cx| {
                                this.context_key(i, "up", w, cx)
                            }))
                            .capture_action(cx.listener(move |this, _: &MoveDown, w, cx| {
                                this.context_key(i, "down", w, cx)
                            }))
                            .capture_action(cx.listener(move |this, _: &Escape, w, cx| {
                                this.context_key(i, "escape", w, cx)
                            }))
                            .capture_action(cx.listener(move |this, _: &IndentInline, w, cx| {
                                this.context_key(i, "tab", w, cx)
                            }))
                            .capture_action(cx.listener(move |this, _: &OutdentInline, w, cx| {
                                this.cycle_agent_mode(i, w, cx)
                            }))
                            .capture_action(cx.listener(
                                move |this, e: &gpui_component::input::Enter, w, cx| {
                                    if e.shift {
                                        cx.propagate();
                                        return;
                                    }
                                    this.context_key(i, "enter", w, cx);
                                },
                            ))
                            .child(
                                div().flex().w_full().child(
                                    div().flex_1().min_w_0().child(
                                        Textarea::new(&doc.editor)
                                            .on_paste(self.paste_handler(i, cx))
                                            .aria_label(format!(
                                                "Message {}",
                                                doc.speaker(self.account.demo)
                                            ))
                                            .appearance(false)
                                            .min_h(px(editor_height))
                                            .max_h(px((self.pane_height * 0.17).clamp(
                                                editor_height,
                                                if small { 140. } else { 180. },
                                            ))),
                                    ),
                                ),
                            ),
                    )
                    .child(self.composer_bar(i, small, cx)),
            );
        let status = if let Some(s) = session {
            if s.interrupted()
                || (s.ready() && s.error.is_none() && !self.account.demo && s.proposal.is_none())
            {
                ""
            } else {
                s.status()
            }
        } else {
            "Offline · local draft"
        };
        let controls = div()
            .flex()
            .items_center()
            .justify_center()
            .gap_2()
            .text_xs()
            .text_color(rgb(MUTED))
            .child(status);
        #[cfg(target_os = "macos")]
        let controls = controls.when(
            i == 0 && (self.account.demo || doc.session.is_none()),
            |row| row.child(self.app_toggle(cx)),
        );
        div()
            .flex()
            .flex_col()
            .items_center()
            .w_full()
            .when(!inline && !personal, |v| v.px_6())
            .when(personal, |v| v.px(px(24.)))
            .when(!status.is_empty(), |v| v.child(controls))
            .when(!doc.followups.is_empty(), |v| {
                v.child(
                    div()
                        .id(("queued-followups", i))
                        .w_full()
                        .max_w(px(self.chat_column(i)))
                        .max_h(px(110.))
                        .overflow_y_scroll()
                        .child(self.queue_shelf(i, cx)),
                )
            })
            .child(ComposerPanel {
                panel,
                editor: doc.editor.focus_handle(cx),
            })
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn composer_bubbles_apply_choices_and_keep_the_draft(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(980.), px(790.)), |w, cx| {
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(false, w, cx);
            ws.hub.appearance.still = true;
            let d = &mut ws.pages[0];
            d.existing = None;
            d.editor.update(cx, |s, cx| s.set_value("Draft", w, cx));
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    for (name, choice) in [
        ("composer-Persona", "choice-Persona-0"),
        ("composer-Repository", "choice-Repository-0"),
        (
            "composer-Attach or configure",
            "choice-Attach or configure-1",
        ),
    ] {
        for target in [name, choice] {
            let point = ui.debug_bounds(target).expect(target).center();
            ui.simulate_click(point, Default::default());
            ui.run_until_parked();
        }
        assert!(ui.debug_bounds("bubble-close").is_none());
    }
    let view = view.unwrap();
    ui.read(|cx| {
        let d = &view.read(cx).pages[0];
        assert!(d.options.research);
        assert_eq!(d.editor.read(cx).value(), "Draft");
    });
    // Research shows as a chip, and clicking it turns research off again.
    let chip = ui
        .debug_bounds("composer-mode-Research")
        .expect("research chip");
    ui.simulate_click(chip.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("composer-mode-Research").is_none());
    ui.read(|cx| {
        let d = &view.read(cx).pages[0];
        assert!(!d.options.research);
        assert_eq!(d.editor.read(cx).value(), "Draft");
    });
    // A long draft gets no expand toggle: it auto-grows and scrolls.
    handle
        .update(&mut ui, |_, w, cx| {
            view.update(cx, |ws, cx| {
                ws.pages[0]
                    .editor
                    .update(cx, |s, cx| s.set_value("line\n".repeat(12), w, cx))
            })
        })
        .unwrap();
    ui.run_until_parked();
    assert!(ui.debug_bounds("expand-draft").is_none());
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn new_chat_preparation_tracks_persona_repo_and_temporary_without_losing_text(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_component::init);
    cx.open_window(size(px(1280.), px(790.)), |w, cx| {
        let view = cx.new(|cx| Workspace::new(w, cx));
        view.update(cx, |ws, cx| {
            let d = &mut ws.pages[0];
            d.existing = None;
            d.space_id = None;
            d.options = Default::default();
            let mut session = Session::fixture();
            let mut selection = session.watch_preparation();
            d.session = Some(session);
            d.editor
                .update(cx, |e, cx| e.set_value("Private draft", w, cx));
            ws.pick(
                0,
                &Choice::Persona(Some("iris".into()), "Iris".into()),
                w,
                cx,
            );
            assert_eq!(
                *selection.borrow_and_update(),
                Some(serde_json::json!({"persona_id":"iris"}))
            );
            ws.pick(0, &Choice::Research, w, cx);
            assert!(!selection.has_changed().unwrap());
            ws.pick(0, &Choice::Repo(Some("repo".into())), w, cx);
            assert!(selection.borrow_and_update().is_none());
            ws.pick(0, &Choice::Temporary, w, cx);
            ws.pick(0, &Choice::Repo(None), w, cx);
            assert_eq!(
                *selection.borrow_and_update(),
                Some(serde_json::json!({"persona_id":"iris","temporary":true}))
            );
            assert_eq!(ws.pages[0].editor.read(cx).value(), "Private draft");
        });
        gpui_component::Root::new(view, w, cx)
    });
}
