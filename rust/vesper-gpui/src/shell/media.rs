use super::*;
use crate::live::media::{Preview, attachment_path};
use std::{collections::VecDeque, sync::Arc};

enum State {
    Loading,
    Image(Arc<Image>),
    Text(String),
    Failed(&'static str),
}
#[derive(Default)]
pub(super) struct Media {
    files: VecDeque<(String, State)>,
    pub(super) previews: rich::PreviewCache,
}

impl Workspace {
    pub(super) fn preview_recent(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let files = self.pages[i]
            .meta
            .iter()
            .rev()
            .flat_map(|m| m["attachments"].as_array().into_iter().flatten())
            .filter(|f| {
                f["content_type"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("image/"))
            })
            .filter_map(attachment_path)
            .take(3)
            .collect::<Vec<_>>();
        for path in files {
            if !self.media.files.iter().any(|(key, _)| key == &path) {
                self.load_preview(path, w, cx);
            }
        }
    }

    pub(super) fn load_preview(&mut self, path: String, w: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = &self.client else {
            return;
        };
        let cache = &mut self.media.files;
        if cache
            .iter()
            .filter(|(_, s)| matches!(s, State::Loading))
            .count()
            >= 4
        {
            return;
        }
        cache.retain(|(key, _)| key != &path);
        if cache.len() >= 12 {
            cache.pop_front();
        }
        cache.push_back((path.clone(), State::Loading));
        let epoch = self.account.epoch;
        let rx = client.preview(path.clone());
        cx.spawn_in(w, async move |this, cx| {
            let result = rx.recv().await.unwrap_or(Err("Session ended"));
            let _ = this.update_in(cx, |this, _, cx| {
                if this.account.epoch != epoch {
                    return;
                }
                let Some((_, slot)) = this.media.files.iter_mut().find(|(key, _)| key == &path)
                else {
                    return;
                };
                *slot = match result {
                    Ok(Preview::Png(data)) => {
                        let image = Arc::new(Image::from_bytes(ImageFormat::Png, data));
                        if this.account.photo_path.as_ref() == Some(&path) {
                            this.account.photo = Some(image.clone());
                        }
                        State::Image(image)
                    }
                    Ok(Preview::Text(s)) => State::Text(s),
                    Err(err) => State::Failed(err),
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Keep a photo with its message. The small authenticated preview is only
    /// used inline, opening it still fetches the full resolution attachment.
    pub(super) fn chat_attachment(
        &self,
        i: usize,
        file: &Value,
        sent: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        use viewer::files::{File, Files, Inline};
        let column = div().w_full().max_w(px(self.chat_column(i)));
        let Some(path) = attachment_path(file) else {
            return column.child(self.attachment(file, false, cx));
        };
        let Ok(Some(image)) = self.media.picture(&path) else {
            return column.child(self.attachment(file, false, cx));
        };
        let name = file["filename"].as_str().unwrap_or("Image").to_owned();
        let original = match (&self.client, file["id"].as_str()) {
            (Some(client), Some(id)) => File::Original(
                client.clone(),
                id.to_owned(),
                path.starts_with("/api/v1/library/"),
            ),
            _ => File::Image(image.clone()),
        };
        let id = SharedString::from(format!("message-image-{path}"));
        let hide = Button::new("hide-photo")
            .small()
            .ghost()
            .bg(rgb(SURFACE))
            .icon(gpui_kit_assets::IconName::EyeOff)
            .accessibility_label("Hide preview")
            .tooltip("Hide preview")
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.media.files.retain(|(key, _)| key != &path);
                cx.notify();
            }));
        column.py_1().child(div().id(id).child(Files {
            entries: vec![(name, original)],
            remove: vec![],
            inline: Some(Inline::Photo {
                image,
                sent,
                hide: Box::new(hide),
            }),
        }))
    }

    pub(super) fn attachment(&self, file: &Value, inspector: bool, cx: &mut Context<Self>) -> Div {
        let name = file["filename"].as_str().unwrap_or("Attachment").to_owned();
        let Some(path) = attachment_path(file) else {
            return div().child(name);
        };
        if (file["content_type"] == "application/pdf"
            || name.to_ascii_lowercase().ends_with(".pdf"))
            && let Some(client) = self.client.clone()
            && let Some(id) = file["id"].as_str()
        {
            return div().child(div().id(SharedString::from(path.clone())).child(
                viewer::files::Files {
                    entries: vec![(
                        name,
                        viewer::files::File::Pdf(
                            client,
                            id.to_string(),
                            path.starts_with("/api/v1/library/"),
                        ),
                    )],
                    inline: Some(viewer::files::Inline::Document(div())),
                    remove: vec![],
                },
            ));
        }
        self.preview_card(name, path, inspector, cx)
    }

    pub(super) fn preview_card(
        &self,
        name: String,
        path: String,
        inspector: bool,
        cx: &Context<Self>,
    ) -> Div {
        let mut panel = div()
            .flex()
            .flex_col()
            .items_start()
            .w_full()
            .max_w(px(690.))
            .gap_1()
            .p_2()
            .text_xs()
            .text_color(rgb(MUTED));
        let state = self
            .media
            .files
            .iter()
            .find(|(key, _)| key == &path)
            .map(|(_, s)| s);
        let expanded = matches!(state, Some(State::Image(_) | State::Text(_)));
        let key = SharedString::from(format!("preview-{inspector}-{path}"));
        let original = path
            .strip_prefix("/api/v1/chat-attachments/")
            .map(|rest| (rest, false))
            .or_else(|| {
                path.strip_prefix("/api/v1/library/")
                    .map(|rest| (rest, true))
            })
            .and_then(|(rest, library)| {
                Some(viewer::files::File::Original(
                    self.client.clone()?,
                    rest.strip_suffix("/content")?.into(),
                    library,
                ))
            });
        let loaded = match state {
            Some(State::Image(data)) => Some(viewer::files::File::Image(data.clone())),
            Some(State::Text(text)) => Some(viewer::files::File::Text(text.clone())),
            _ => None,
        };
        let title = name.clone();
        let scope = key.clone();
        panel = panel.child(
            Button::new(key)
                .small()
                .ghost()
                .label(if expanded {
                    "Hide preview".to_string()
                } else {
                    name
                })
                .tooltip(if expanded {
                    "Hide preview"
                } else {
                    "Preview attachment"
                })
                .disabled(matches!(state, Some(State::Loading)))
                .on_click(cx.listener(move |this, _, w, cx| {
                    if expanded {
                        this.media.files.retain(|(key, _)| key != &path);
                        cx.notify();
                    } else {
                        this.load_preview(path.clone(), w, cx);
                    }
                })),
        );
        let inline = match state {
            Some(State::Loading) => panel.child("Loading…"),
            Some(State::Failed(e)) => panel.child(*e),
            Some(State::Image(data)) => panel.child(crate::shell::style::preview(
                data.clone(),
                if inspector { 190. } else { 320. },
            )),
            Some(State::Text(s)) => panel.child(div().text_color(rgb(TEXT)).child(s.clone())),
            None => panel,
        };
        if let Some(file) = loaded {
            div()
                .w_full()
                .child(div().id(scope).child(viewer::files::Files {
                    entries: vec![(title, original.unwrap_or(file))],
                    remove: vec![],
                    inline: Some(viewer::files::Inline::Document(inline)),
                }))
        } else {
            inline
        }
    }
}

impl Media {
    pub(super) fn picture(&self, path: &str) -> Result<Option<Arc<Image>>, &'static str> {
        match self
            .files
            .iter()
            .find(|(key, _)| key == path)
            .map(|(_, s)| s)
        {
            Some(State::Image(image)) => Ok(Some(image.clone())),
            Some(State::Loading) => Err("Loading image…"),
            Some(State::Failed(message)) => Err(message),
            Some(State::Text(_)) => Err("This item is not an image"),
            None => Ok(None),
        }
    }
}
