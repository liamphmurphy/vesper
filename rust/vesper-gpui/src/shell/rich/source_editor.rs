//! A preview belongs to one editor. Dropping it cancels any pending update.
use super::*;
use crate::live::media::Preview;

#[derive(Default)]
pub(super) enum Mode {
    #[default]
    List,
    Options(usize),
    Detail(usize),
    Edit(usize, Entity<Editor>),
}

pub(super) struct Editor {
    input: Entity<InputState>,
    loading: bool,
    candidate: Option<(String, Arc<Image>)>,
    help: &'static str,
}

fn valid_image_url(raw: &str) -> bool {
    url::Url::parse(raw).is_ok_and(|url| {
        url.scheme() == "https"
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
    })
}

impl Editor {
    pub(super) fn new(w: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| {
            let input =
                cx.new(|cx| InputState::new(w, cx).placeholder("https://example.com/photo.jpg"));
            cx.observe_in(&input, w, |editor: &mut Self, _, w, cx| {
                if editor
                    .candidate
                    .as_ref()
                    .is_some_and(|(raw, _)| raw != editor.input.read(cx).value().trim())
                {
                    editor.candidate = None;
                    editor.help = "Preview the new link before applying.";
                    w.refresh();
                }
            })
            .detach();
            Self {
                input,
                loading: false,
                candidate: None,
                help: "Use a direct HTTPS image link. Changes last for this session.",
            }
        })
    }

    fn preview(&mut self, client: &crate::live::Client, w: &mut Window, cx: &mut Context<Self>) {
        let raw = self.input.read(cx).value().trim().to_owned();
        self.candidate = None;
        if !valid_image_url(&raw) {
            self.help = "Enter a valid HTTPS URL without credentials.";
            w.refresh();
            return;
        }
        self.loading = true;
        self.help = "Loading preview…";
        w.refresh();
        let rx = client.source_image(raw.clone());
        cx.spawn_in(w, async move |this, cx| {
            let result = rx.recv().await;
            let _ = this.update_in(cx, |editor, w, cx| {
                editor.loading = false;
                editor.help = if editor.input.read(cx).value().trim() != raw {
                    "Preview the new link before applying."
                } else if let Ok(Ok(Preview::Png(bytes))) = result {
                    editor.candidate =
                        Some((raw, Arc::new(Image::from_bytes(ImageFormat::Png, bytes))));
                    "Ready to apply."
                } else {
                    "Couldn’t load this image. Check the link and try again."
                };
                w.refresh();
            });
        })
        .detach();
    }

    pub(super) fn view(
        editor: Entity<Self>,
        mode: Entity<Mode>,
        reply: Reply,
        key: (u64, String, String),
        original: Option<Arc<Image>>,
        cx: &App,
    ) -> Div {
        let data = editor.read(cx);
        let candidate = data.candidate.as_ref().map(|(_, image)| image.clone());
        let load = editor.clone();
        let back = mode.clone();
        let client = reply
            .owner
            .upgrade()
            .and_then(|o| o.read(cx).client.clone());
        div()
            .p_2()
            .flex()
            .flex_col()
            .gap_2()
            .child("Image from URL")
            .children(
                candidate
                    .clone()
                    .or(original)
                    .map(|image| style::preview(image, 120.).rounded_lg()),
            )
            .child(
                div()
                    .id("source-url")
                    .debug_selector(|| "source-url".into())
                    .child(Input::new(&data.input).aria_label("Image URL")),
            )
            .child(muted(data.help.into()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        Button::new("preview-url")
                            .debug_selector(|| "preview-url".into())
                            .small()
                            .ghost()
                            .label("Preview image")
                            .disabled(data.loading || client.is_none())
                            .on_click(move |_, w, cx| {
                                if let Some(client) = &client {
                                    load.update(cx, |s, cx| s.preview(client, w, cx));
                                }
                            }),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("cancel-url")
                            .small()
                            .ghost()
                            .label("Cancel")
                            .on_click(move |_, w, cx| {
                                back.update(cx, |m, _| *m = Mode::List);
                                w.refresh();
                            }),
                    )
                    .child(
                        Button::new("apply-url")
                            .debug_selector(|| "apply-url".into())
                            .small()
                            .primary()
                            .label("Apply")
                            .disabled(candidate.is_none())
                            .on_click(move |_, w, cx| {
                                let data = editor.read(cx);
                                let Some((url, image)) = &data.candidate else {
                                    return;
                                };
                                if data.input.read(cx).value().trim() != url {
                                    return;
                                }
                                let image = image.clone();
                                let _ = reply.owner.update(cx, |ws, cx| {
                                    if reply.current(ws).is_some() && ws.account.epoch == key.0 {
                                        ws.hub.source_images.insert(key.clone(), image);
                                        cx.notify();
                                    }
                                });
                                mode.update(cx, |m, _| *m = Mode::List);
                                w.refresh();
                            }),
                    ),
            )
    }
}

#[cfg(test)]
#[test]
fn source_image_links_require_https_without_credentials() {
    assert!(valid_image_url("https://example.org/photo.png?size=2"));
    for raw in [
        "http://example.org",
        "file:///tmp/a",
        "https://user@example.org",
        "/api/v1/library",
    ] {
        assert!(!valid_image_url(raw));
    }
}
