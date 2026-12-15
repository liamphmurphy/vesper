use super::*;
use gpui_component::{
    Icon,
    menu::{DropdownMenu, PopupMenuItem},
};
use gpui_kit_assets::IconName as Glyph;
use std::path::PathBuf;

#[derive(Clone)]
enum Choice {
    Persona(Option<String>, String),
    Model(String, String),
    Effort(String),
    Repo(Option<String>),
    Research,
    Temporary,
    Attach,
}
impl Document {
    pub(super) fn speaker(&self, demo: bool) -> String {
        self.persona.clone().unwrap_or_else(|| {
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
    fn add_files(&mut self, paths: Vec<PathBuf>) {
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
                    "Message {}… (/ for commands, @ for personas)",
                    d.speaker(self.account.demo)
                );
                d.editor.update(cx, |s, cx| s.set_placeholder(label, w, cx));
            }
            Choice::Repo(repo) if d.existing.is_none() => d.options.repo = repo.clone(),
            Choice::Model(harness, model) => {
                d.options.harness = Some(harness.clone());
                d.options.model = Some(model.clone());
                d.options.effort = None;
            }
            Choice::Effort(effort) => d.options.effort = Some(effort.clone()),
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
        button.disabled(items.is_empty()).dropdown_menu_with_anchor(
            Anchor::BottomLeft,
            move |mut menu, _, _| {
                for (title, choice) in items.clone() {
                    let view = view.clone();
                    menu = menu.item(PopupMenuItem::new(title).on_click(move |_, w, cx| {
                        let _ = view.update(cx, |this, cx| this.pick(i, &choice, w, cx));
                    }));
                }
                menu.scrollable(true)
            },
        )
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
                "Default persona".into(),
                Choice::Persona(None, String::new()),
            ));
            people.extend(self.personas.iter().map(|p| {
                (
                    p.name.clone(),
                    Choice::Persona(Some(p.id.clone()), p.name.clone()),
                )
            }));
        }
        let selected = opts
            .model
            .as_ref()
            .or(doc.current_model.as_ref())
            .cloned()
            .unwrap_or_else(|| "Default".into());
        let mut models = vec![];
        let mut efforts = vec![("Default effort".into(), Choice::Effort("default".into()))];
        for harness in self
            .models
            .as_array()
            .into_iter()
            .flatten()
            .filter(|h| h["available"] == true)
        {
            let Some(h) = harness["harness"].as_str() else {
                continue;
            };
            for m in harness["models"].as_array().into_iter().flatten() {
                let Some(id) = m["id"].as_str() else {
                    continue;
                };
                models.push((
                    format!("{} · {}", h, m["label"].as_str().unwrap_or(id)),
                    Choice::Model(h.into(), id.into()),
                ));
                if id == selected && opts.harness.as_deref().is_none_or(|v| v == h) {
                    efforts.extend(
                        m["efforts"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|e| e.as_str())
                            .map(|e| (e.to_string(), Choice::Effort(e.into()))),
                    );
                }
            }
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
            s.chars()
                .take(if small { 8 } else { 18 })
                .collect::<String>()
        };
        let persona = button("Persona")
            .icon(Icon::new(Glyph::CircleUser).size(px(16.)))
            .when(!small, |v| v.label(abbreviated(&speaker)));
        let model = button("Model")
            .icon(Icon::new(Glyph::Bot))
            .when(!small || !busy, |v| v.label(abbreviated(&selected)));
        let repo = button("Repository")
            .icon(Icon::new(Glyph::GitBranch))
            .when(!small, |v| v.label(abbreviated(repository)));
        let effort = button("Effort").label(
            opts.effort
                .as_deref()
                .or(doc.extra["effort"].as_str())
                .unwrap_or("Effort")
                .to_owned(),
        );
        div()
            .flex()
            .items_center()
            .gap_1()
            .w_full()
            .child(self.picker(
                i,
                button("Attach or configure").icon(IconName::Plus),
                add,
                cx,
            ))
            .child(self.picker(i, persona, people, cx))
            .child(div().flex_1())
            .when(!busy, |v| {
                v.child(self.picker(i, model, models, cx))
                    .when(efforts.len() > 1, |v| {
                        v.child(self.picker(i, effort, efforts, cx))
                    })
                    .child(self.picker(i, repo, repos, cx))
                    .child(self.voice_button(i, cx))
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

    fn suggestions(&self, i: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let d = &self.pages[i];
        let draft = d.editor.read(cx).value();
        let mut choices: Vec<(String, Choice)> = vec![];
        if d.session.is_some() {
            if let Some(query) = draft.strip_prefix('@').filter(|_| d.existing.is_none()) {
                choices = self
                    .personas
                    .iter()
                    .filter(|p| p.name.to_lowercase().starts_with(&query.to_lowercase()))
                    .take(5)
                    .map(|p| {
                        (
                            format!("@{}", p.name),
                            Choice::Persona(Some(p.id.clone()), p.name.clone()),
                        )
                    })
                    .collect();
            } else if draft.starts_with('/') {
                choices = [
                    ("/attach", Choice::Attach),
                    ("/research", Choice::Research),
                    ("/temporary", Choice::Temporary),
                ]
                .into_iter()
                .filter(|(label, _)| {
                    label.starts_with(draft.as_ref())
                        && (*label != "/temporary" || d.existing.is_none())
                })
                .map(|(s, c)| (s.into(), c))
                .collect();
            }
        }
        div()
            .flex()
            .flex_wrap()
            .children(choices.into_iter().enumerate().map(|(n, (label, choice))| {
                Button::new(("completion", n))
                    .small()
                    .ghost()
                    .label(label)
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.pages[i]
                            .editor
                            .update(cx, |s, cx| s.set_value("", w, cx));
                        this.pick(i, &choice, w, cx);
                    }))
            }))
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
        let panel = div()
            .debug_selector(|| "composer".into())
            .w_full()
            .max_w(px(768.))
            .mb_5()
            .p_3()
            .rounded(px(16.))
            .shadow_md()
            .bg(rgb(0x2c2c2c))
            .border_1()
            .border_color(rgb(BORDER))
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
                v.child(div().flex().flex_wrap().children(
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
                            .label(name)
                            .icon(IconName::Close)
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
                    .capture_action(cx.listener(
                        move |this, e: &gpui_component::input::Enter, w, cx| {
                            if e.shift {
                                cx.propagate();
                                return;
                            }
                            if this.pages[i]
                                .editor
                                .update(cx, |s, cx| s.marked_text_range(w, cx).is_some())
                            {
                                cx.propagate();
                                return;
                            }
                            cx.stop_propagation();
                            this.send(w, cx);
                        },
                    ))
                    .child(
                        Textarea::new(&doc.editor)
                            .aria_label(format!("Message {}", doc.speaker(self.account.demo)))
                            .appearance(false)
                            .h(px(50.)),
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
