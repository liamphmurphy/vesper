//! Finder and Screenshot to Chat only prepare a draft. The composer owns Send.
use super::*;
use crate::live::Attachment;
use std::path::PathBuf;
use vesper_client_chat::chat::composer_commands::cc_chat_composer_attachment_problem;

struct Item {
    label: String,
    attachment: Result<Attachment, String>,
}
fn check(path: PathBuf, capture: bool) -> Item {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let size = path
        .metadata()
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len());
    let attachment = match size {
        None => Err("File unavailable".to_string()),
        Some(n) => {
            if let Some(problem) =
                cc_chat_composer_attachment_problem(name.clone(), n.min(i64::MAX as u64) as i64)
            {
                Err(problem)
            } else if capture {
                // Host-generated files are deleted on shutdown. Reuse encrypted paste storage.
                std::fs::read(path)
                    .map_err(|_| "Cannot read screenshot".to_string())
                    .and_then(|bytes| Attachment::pasted(bytes).map_err(String::from))
            } else {
                Ok(Attachment::File(path))
            }
        }
    };
    let label = match &attachment {
        Err(problem) => format!("{name} · {problem}"),
        Ok(_) => format!("{name} · {} KB", size.unwrap_or_default().div_ceil(1024)),
    };
    Item { label, attachment }
}

pub(super) struct Picker {
    items: Vec<Item>,
    filter: Entity<InputState>,
}
impl Workspace {
    pub(super) fn review_files(
        &mut self,
        files: Vec<PathBuf>,
        shots: Vec<PathBuf>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let epoch = self.account.epoch;
        cx.spawn_in(w, async move |this, cx| {
            let items = cx
                .background_executor()
                .spawn(async move {
                    files
                        .into_iter()
                        .map(|p| check(p, false))
                        .chain(shots.into_iter().map(|p| check(p, true)))
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update_in(cx, |s, w, cx| {
                if s.account.epoch != epoch {
                    return;
                }
                if let Some(p) = &mut s.desktop.intake {
                    p.items.extend(items)
                } else {
                    let filter = cx.new(|cx| {
                        InputState::new(w, cx).placeholder("Find a persona or conversation")
                    });
                    cx.observe(&filter, |_, _, cx| cx.notify()).detach();
                    filter.update(cx, |e, cx| e.focus(w, cx));
                    s.desktop.intake = Some(Picker { items, filter });
                }
                cx.notify()
            });
        })
        .detach();
    }
    fn attach_reviewed(
        &mut self,
        chat: Option<usize>,
        persona: Option<&str>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = &self.desktop.intake else {
            return;
        };
        let files = p
            .items
            .iter()
            .filter_map(|item| item.attachment.clone().ok())
            .collect::<Vec<_>>();
        if files.is_empty() {
            return;
        }
        if let Some(i) = chat {
            let Some(d) = self.pages.get(i) else { return };
            if d.archived
                || d.deleted
                || d.editing
                || d.existing.is_none()
                || d.pasting + d.options.files.len() + files.len() > 5
            {
                return;
            }
            self.navigate_to(i, false, w, cx);
            self.pages[i].options.files.extend(files);
        } else {
            for group in files.chunks(5) {
                if !self.linked_chat(persona, false, w, cx) {
                    return;
                }
                self.pages[self.nav.current()]
                    .options
                    .files
                    .extend_from_slice(group);
            }
        }
        self.desktop.intake = None;
        cx.notify();
    }
    pub(super) fn intake_view(&self, cx: &Context<Self>) -> Option<Div> {
        let p = self.desktop.intake.as_ref()?;
        let count = p.items.iter().filter(|i| i.attachment.is_ok()).count();
        let query = p.filter.read(cx).value().to_lowercase();
        let mut rows = div()
            .id("file-targets")
            .flex()
            .flex_col()
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .gap_1();
        for (i, persona) in self.personas.iter().enumerate() {
            if self.hidden_personas.contains(&persona.id)
                || !persona.name.to_lowercase().contains(&query)
            {
                continue;
            }
            let id = persona.id.clone();
            rows = rows.child(
                Button::new(("file-persona", i))
                    .ghost()
                    .label(format!("New chat with {}", persona.name))
                    .disabled(count == 0)
                    .on_click(
                        cx.listener(move |s, _, w, cx| s.attach_reviewed(None, Some(&id), w, cx)),
                    ),
            );
        }
        rows = rows.child(
            div()
                .text_sm()
                .text_color(rgb(MUTED))
                .child("Existing conversations · 5 attachments per message"),
        );
        for (i, d) in self.pages.iter().enumerate().rev() {
            if d.existing.is_none()
                || d.deleted
                || d.archived
                || d.dock_only
                || !d.page.title.to_lowercase().contains(&query)
            {
                continue;
            }
            let full = count + d.pasting + d.options.files.len() > 5;
            let name = format!(
                "{} · {}{}",
                d.page.title,
                d.speaker(false),
                if full { " · Too many files" } else { "" }
            );
            rows = rows.child(
                Button::new(("file-chat", i))
                    .ghost()
                    .label(name)
                    .disabled(full || count == 0 || d.editing)
                    .on_click(
                        cx.listener(move |s, _, w, cx| s.attach_reviewed(Some(i), None, w, cx)),
                    ),
            );
        }
        let cancel = |s: &mut Workspace, w: &mut Window, cx: &mut Context<Workspace>| {
            s.desktop.intake = None;
            s.focus_document(w, cx);
            cx.notify()
        };
        let primary = if count > 5 {
            format!("Start {} drafts", count.div_ceil(5))
        } else {
            "New chat".into()
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .bg(gpui::black().opacity(0.45))
                .flex()
                .items_center()
                .justify_center()
                .occlude()
                .on_key_down(cx.listener(move |s, e: &KeyDownEvent, w, cx| {
                    if e.keystroke.key == "escape" {
                        cancel(s, w, cx);
                        cx.stop_propagation()
                    }
                }))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .w(px(520.))
                        .h(relative(0.8))
                        .p_4()
                        .rounded_xl()
                        .gap_3()
                        .bg(rgb(SURFACE))
                        .text_color(rgb(TEXT))
                        .child(format!("Attach to a draft · {count} ready"))
                        .child(
                            div()
                                .id("file-review")
                                .max_h(rems(7.))
                                .overflow_y_scroll()
                                .text_sm()
                                .children(p.items.iter().map(|i| div().child(i.label.clone()))),
                        )
                        .child(Input::new(&p.filter))
                        .child(rows)
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .justify_end()
                                .child(
                                    Button::new("files-cancel")
                                        .ghost()
                                        .label("Cancel")
                                        .on_click(cx.listener(move |s, _, w, cx| cancel(s, w, cx))),
                                )
                                .child(
                                    Button::new("files-new")
                                        .primary()
                                        .label(primary)
                                        .disabled(count == 0)
                                        .on_click(cx.listener(|s, _, w, cx| {
                                            s.attach_reviewed(None, None, w, cx)
                                        })),
                                ),
                        ),
                ),
        )
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn file_review_explains_rejections_and_keeps_existing_chat_text(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("notes.txt");
    let bad = tmp.path().join("unsupported.xyz123");
    std::fs::write(&file, b"sample").unwrap();
    std::fs::write(&bad, b"ignored").unwrap();
    assert!(check(bad.clone(), false).attachment.is_err());
    let mut view = None;
    let handle = cx.open_window(size(px(760.), px(810.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.pages[0].existing = Some("chat".into());
            s.pages[0].session = Some(Session::fixture());
            s.pages[0]
                .editor
                .update(cx, |e, cx| e.set_value("keep me", w, cx));
            let mut files = vec![file; 5];
            files.push(bad);
            s.review_files(files, vec![], w, cx);
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            assert_eq!(s.desktop.intake.as_ref().unwrap().items.len(), 6);
            assert!(s.pages[0].options.files.is_empty());
            s.attach_reviewed(Some(0), None, w, cx);
            assert_eq!(s.pages[0].options.files.len(), 5);
            assert_eq!(s.pages[0].editor.read(cx).value().as_ref(), "keep me");
            assert!(s.desktop.intake.is_none());
        })
    });
}
