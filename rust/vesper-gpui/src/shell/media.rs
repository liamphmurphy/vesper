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
pub(super) struct Media(VecDeque<(String, State)>);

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
            if !self.media.0.iter().any(|(key, _)| key == &path) {
                self.load_preview(path, w, cx);
            }
        }
    }

    pub(super) fn load_preview(&mut self, path: String, w: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = &self.client else {
            return;
        };
        let cache = &mut self.media.0;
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
                let Some((_, slot)) = this.media.0.iter_mut().find(|(key, _)| key == &path) else {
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

    pub(super) fn attachment(&self, file: &Value, inspector: bool, cx: &mut Context<Self>) -> Div {
        let name = file["filename"].as_str().unwrap_or("Attachment").to_owned();
        let Some(path) = attachment_path(file) else {
            return div().child(name);
        };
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
            .0
            .iter()
            .find(|(key, _)| key == &path)
            .map(|(_, s)| s);
        let expanded = matches!(state, Some(State::Image(_) | State::Text(_)));
        let key = SharedString::from(format!("preview-{inspector}-{path}"));
        panel = panel.child(
            Button::new(key)
                .small()
                .ghost()
                .label(name)
                .tooltip(if expanded {
                    "Hide preview"
                } else {
                    "Preview attachment"
                })
                .disabled(matches!(state, Some(State::Loading)))
                .on_click(cx.listener(move |this, _, w, cx| {
                    if expanded {
                        this.media.0.retain(|(key, _)| key != &path);
                        cx.notify();
                    } else {
                        this.load_preview(path.clone(), w, cx);
                    }
                })),
        );
        match state {
            Some(State::Loading) => panel.child("Loading…"),
            Some(State::Failed(e)) => panel.child(*e),
            Some(State::Image(data)) => panel.child(crate::shell::style::preview(
                data.clone(),
                if inspector { 190. } else { 320. },
            )),
            Some(State::Text(s)) => panel.child(div().text_color(rgb(TEXT)).child(s.clone())),
            None => panel,
        }
    }
}

impl Media {
    pub(super) fn picture(&self, path: &str) -> Result<Option<Arc<Image>>, &'static str> {
        match self.0.iter().find(|(key, _)| key == path).map(|(_, s)| s) {
            Some(State::Image(image)) => Ok(Some(image.clone())),
            Some(State::Loading) => Err("Loading image…"),
            Some(State::Failed(message)) => Err(message),
            Some(State::Text(_)) => Err("This item is not an image"),
            None => Ok(None),
        }
    }
}
