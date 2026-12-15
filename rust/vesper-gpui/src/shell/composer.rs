use super::*;
mod context;
mod models;
mod people;
pub(super) use context::ContextPicker;
use gpui_component::input::{Escape, IndentInline, MoveDown, MoveUp};
use gpui_component::{
    Icon,
    menu::{DropdownMenu, PopupMenuItem},
};
use gpui_kit_assets::IconName as Glyph;
use std::path::PathBuf;

#[derive(Clone)]
enum Choice {
    Persona(Option<String>, String),
    Repo(Option<String>),
    Research,
    Temporary,
    Attach,
}
impl Document {
    pub(super) fn speaker(&self, demo: bool) -> String {
        self.persona
            .clone()
            .or_else(|| self.fallback_persona.clone())
            .unwrap_or_else(|| {
                if self.session.is_none() {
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
            if self.options.files.contains(&path) {
                continue;
            }
            if self.options.files.len() >= 5 {
                self.notice = Some("Attach up to five files per message".into());
                break;
            }
            self.options.files.push(path);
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
                let label = format!(
                    "Message {}… (/ for commands, @ for context)",
                    d.speaker(self.account.demo)
                );
                d.editor.update(cx, |s, cx| s.set_placeholder(label, w, cx));
            }
            Choice::Repo(repo) if d.existing.is_none() => d.options.repo = repo.clone(),
            Choice::Research => d.options.research = !d.options.research,
            Choice::Temporary if d.existing.is_none() => d.options.temporary = !d.options.temporary,
            Choice::Attach => {
                let paths = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: true,
                    prompt: Some("Attach".into()),
                });
                cx.spawn_in(w, async move |this, cx| {
                    if let Ok(Ok(Some(files))) = paths.await {
                        let _ = this.update_in(cx, |this, _, cx| {
                            this.pages[i].add_files(files);
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            _ => {}
        }
        d.editor.update(cx, |s, cx| s.focus(w, cx));
        cx.notify();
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
        button
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |mut menu, _, _| {
                for (n, (title, choice)) in items.iter().cloned().enumerate() {
                    let view = view.clone();
                    let active = match &choice {
                        Choice::Persona(id, _) => *id == selected,
                        Choice::Repo(url) => *url == repo,
                        _ => false,
                    };
                    let persona = matches!(choice, Choice::Persona(Some(_), _));
                    let label = title.clone();
                    let row = PopupMenuItem::element(move |_, cx| {
                        let content = div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .h(px(26.))
                            .text_size(px(13.))
                            .when(persona, |d| d.child(character::badge(&label, &Value::Null)))
                            .when(active, |d| d.text_color(rgb(style::BLUE)))
                            .child(label.clone());
                        style::enter(
                            ("composer-choice", n),
                            content,
                            150,
                            5.,
                            still || cx.reduce_motion(),
                        )
                    })
                    .accessibility_label(title)
                    .checked(active);
                    menu = menu.item(row.on_click(move |_, w, cx| {
                        let _ = view.update(cx, |this, cx| this.pick(i, &choice, w, cx));
                    }));
                }
                menu.min_w(px(180.)).scrollable(true)
            })
            .into_any_element()
    }

    fn composer_bar(
        &self,
        i: usize,
        small: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let doc = &self.pages[i];
        let opts = &doc.options;
        let chat = doc.session.as_ref();
        let busy = chat.is_some_and(|s| s.busy);
        let draft = doc.editor.read(cx).value();
        let locked =
            chat.is_some_and(|s| !s.ready() || s.proposal.is_some()) || doc.archived || doc.deleted;
        let speaker = doc.speaker(self.account.demo);
        let mut add = vec![];
        if chat.is_some() && !busy {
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
        if doc.existing.is_none() && chat.is_some() {
            people.push((
                format!(
                    "Default · {}",
                    doc.fallback_persona
                        .as_deref()
                        .unwrap_or(self.default_name())
                ),
                Choice::Persona(None, String::new()),
            ));
            people.extend(self.personas.iter().map(|p| {
                (
                    p.name.clone(),
                    Choice::Persona(Some(p.id.clone()), p.name.clone()),
                )
            }));
        }
        let mut repos = vec![];
        if doc.existing.is_none() && chat.is_some() {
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
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(13.))
                .child(label)
        };
        let chevron = || {
            Icon::new(IconName::ChevronDown)
                .size(px(12.))
                .text_color(rgb(MUTED))
        };
        let persona = button("Persona")
            .child(character::badge(&speaker, portrait))
            .child(text(abbreviated(&speaker)))
            .when(!people.is_empty(), |b| b.child(chevron()));
        let repo = button("Repository")
            .child(
                Icon::new(Glyph::GitBranch)
                    .text_color(rgb(MUTED))
                    .size(px(14.)),
            )
            .when(!small || repository.chars().count() <= 7, |b| {
                b.child(text(abbreviated(repository)))
            })
            .when(!repos.is_empty(), |b| b.child(chevron()));
        div()
            .flex()
            .items_center()
            .gap_1()
            .flex_wrap()
            .w_full()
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
            .child(self.picker(i, persona, people, cx))
            .child(div().flex_1())
            .when(!busy, |v| {
                v.child(self.model_button(i, small, cx))
                    .child(self.picker(i, repo, repos, cx))
                    .when(!self.is_inline_draft(i), |v| {
                        v.child(self.voice_button(i, cx))
                    })
            })
            .when(busy, |v| {
                v.child(
                    button("Queue follow-up")
                        .label("Queue")
                        .disabled(draft.trim().is_empty() || doc.mutating)
                        .on_click(
                            cx.listener(move |this, _, w, cx| {
                                this.intervene(i, "followups", w, cx)
                            }),
                        ),
                )
                .child(
                    button("Steer turn")
                        .label("Steer")
                        .disabled(draft.trim().is_empty() || doc.mutating)
                        .on_click(
                            cx.listener(move |this, _, w, cx| this.intervene(i, "steer", w, cx)),
                        ),
                )
            })
            .when(busy, |v| {
                v.child(
                    Button::new("stop")
                        .rounded(px(18.))
                        .icon(Icon::new(Glyph::Square))
                        .accessibility_label("Stop turn")
                        .disabled(doc.existing.is_none() || doc.mutating)
                        .on_click(
                            cx.listener(move |this, _, w, cx| this.intervene(i, "cancel", w, cx)),
                        ),
                )
            })
            .when(!busy, |v| {
                v.child(
                    Button::new("send")
                        .primary()
                        .with_size(px(36.))
                        .rounded(px(18.))
                        .icon(IconName::ArrowUp)
                        .accessibility_label(if doc.editing {
                            "Replace last message"
                        } else if chat.is_some() {
                            "Send message"
                        } else {
                            "Add local message"
                        })
                        .disabled(locked || draft.trim().is_empty())
                        .on_click(cx.listener(|this, _, w, cx| this.send(w, cx))),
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
        let locked = session.is_some_and(|s| s.busy);
        let editor = doc.editor.clone();
        let panel =
            div()
                .debug_selector(|| "composer".into())
                .w_full()
                .max_w(px(768.))
                .mb(px(22.))
                .px_3()
                .py(px(11.))
                .rounded(px(18.))
                .shadow_md()
                .bg(rgb(0x2b2b2c))
                .border_1()
                .border_color(rgb(BORDER))
                .id(("composer-panel", i))
                .when(self.model_picker == Some(i), |v| {
                    v.border_color(rgb(0x377dc9))
                })
                .in_focus(|v| v.border_color(rgb(0x377dc9)).shadow_lg())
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
                .when(!doc.options.files.is_empty(), |v| {
                    v.child(div().flex().flex_wrap().gap_1().children(
                        doc.options.files.iter().enumerate().map(|(n, path)| {
                            let name = path
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .chars()
                                .take(32)
                                .collect::<String>();
                            Button::new(("remove", n))
                                .small()
                                .h(px(34.))
                                .accessibility_label(format!("Remove {name}"))
                                .when(
                                    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                                        matches!(
                                            e.to_ascii_lowercase().as_str(),
                                            "png" | "jpg" | "jpeg" | "webp"
                                        )
                                    }),
                                    |b| {
                                        b.child(
                                            img(path.clone())
                                                .size(px(26.))
                                                .object_fit(ObjectFit::Cover)
                                                .rounded_md(),
                                        )
                                    },
                                )
                                .child(div().text_xs().child(name))
                                .child(Icon::new(IconName::Close).size(px(12.)))
                                .disabled(locked)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.pages[i].options.files.remove(n);
                                    cx.notify();
                                }))
                        }),
                    ))
                })
                .when(doc.options.research, |v| v.child("Research"))
                .when(doc.options.temporary, |v| v.child("Temporary chat"))
                .when(doc.editing, |v| {
                    v.child(
                        Button::new("cancel-edit")
                            .small()
                            .label("Replacing the last turn · Cancel edit")
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.pages[i].editing = false;
                                this.pages[i]
                                    .editor
                                    .update(cx, |s, cx| s.set_value("", w, cx));
                                cx.notify();
                            })),
                    )
                })
                .child(self.suggestions(i, cx))
                .child(
                    div()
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
                            Textarea::new(&doc.editor)
                                .aria_label(format!("Message {}", doc.speaker(self.account.demo)))
                                .appearance(false)
                                .h(px(54.)),
                        ),
                )
                .child(self.composer_bar(i, small, cx));
        let status = if let Some(s) = session {
            if s.ready() && s.error.is_none() && !self.account.demo && s.proposal.is_none() {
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
            .px_6()
            .when(!status.is_empty(), |v| v.child(controls))
            .child(panel)
    }
}
