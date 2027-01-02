//! One read-only viewer for local drafts and authenticated
//! attachments. Never execute or embed HTML from a dropped or pasted file.
use super::*;
use crate::live::{Attachment, Client};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use std::{
    io::{Cursor, Read},
    sync::Arc,
};

#[derive(Clone)]
pub(in crate::shell) enum File {
    Draft(Attachment),
    Image(Arc<Image>),
    Text(String),
    Page(Client, String),
    Pdf(Client, String, bool),
    Original(Client, String, bool),
}
pub(in crate::shell) enum Inline {
    Document(Div),
    Photo {
        image: Arc<Image>,
        sent: bool,
        hide: Box<Button>,
    },
}
#[derive(IntoElement)]
pub(in crate::shell) struct Files {
    pub entries: Vec<(String, File)>,
    pub remove: Vec<Button>,
    pub inline: Option<Inline>,
}
enum Content {
    Picture(Arc<Image>, u32, u32),
    Text(String),
}
#[derive(Default)]
struct State {
    index: usize,
    page: usize,
    pages: usize,
    zoom: f32,
    result: Option<Result<Content, &'static str>>,
    pdf: Option<Arc<Vec<u8>>>,
    task: Option<Task<()>>,
}
fn picture(data: Arc<Image>) -> Result<Content, &'static str> {
    let (x, y) = image::ImageReader::new(Cursor::new(data.bytes()))
        .with_guessed_format()
        .map_err(|_| "Unreadable image")?
        .into_dimensions()
        .map_err(|_| "Unknown image dimensions")?;
    if x == 0 || y == 0 {
        return Err("Empty image");
    }
    Ok(Content::Picture(data, x, y))
}
type Loaded = Result<(Content, Option<Arc<Vec<u8>>>, usize), &'static str>;
fn read_file(file: File, bytes: Option<Arc<Vec<u8>>>, page: usize) -> Loaded {
    let single = |data| Ok((data, None, 1));
    let data = match (bytes, file) {
        (Some(bytes), File::Original(..)) => return decode_file(Arc::unwrap_or_clone(bytes)),
        (Some(bytes), _) => bytes,
        (_, File::Text(s)) => return single(Content::Text(s)),
        (
            _,
            File::Image(image)
            | File::Draft(Attachment::Paste {
                image: Some(image), ..
            }),
        ) => return single(picture(image)?),
        (_, File::Draft(Attachment::File(path))) => {
            let mut bytes = Vec::new();
            let f = std::fs::File::open(&path).map_err(|_| "Can’t open file")?;
            if !f.metadata().is_ok_and(|m| m.is_file()) {
                return Err("Select a regular file");
            }
            f.take(Attachment::LIMIT as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| "Can’t read file")?;
            if bytes.len() > Attachment::LIMIT {
                return Err("File exceeds 25 MB");
            }
            if bytes.starts_with(b"%PDF-") {
                Arc::new(bytes)
            } else {
                return decode_file(bytes);
            }
        }
        _ => return Err("Attachment unavailable"),
    };
    let (png, pages) = knowledge::render_pdf_page(&data, page, 1440)?;
    Ok((
        picture(Arc::new(Image::from_bytes(ImageFormat::Png, png)))?,
        Some(data),
        pages,
    ))
}
fn decode_file(bytes: Vec<u8>) -> Loaded {
    let single = |data| Ok((data, None, 1));
    if bytes.len() > Attachment::LIMIT {
        return Err("File exceeds 25 MB");
    }
    if image::guess_format(&bytes).is_ok() {
        if let Attachment::Paste {
            image: Some(im), ..
        } = Attachment::pasted(bytes)?
        {
            return single(picture(im)?);
        }
        Err("Unreadable image")
    } else {
        if bytes.contains(&0) {
            return Err("Preview unavailable for this format");
        }
        let mut text =
            String::from_utf8(bytes).map_err(|_| "Preview unavailable for this format")?;
        if text.len() > 64000 {
            text.truncate(text.floor_char_boundary(64000));
            text.push_str("\n… Preview truncated")
        }
        single(Content::Text(text))
    }
}
impl State {
    fn load(
        &mut self,
        index: usize,
        file: File,
        page: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index != self.index || page == 0 {
            self.pdf = None;
            self.zoom = 0.;
            self.pages = 1
        }
        self.index = index;
        self.page = page.max(1);
        self.result = None;
        let page = self.page;
        let bytes = self.pdf.clone();
        let rx = match &file {
            File::Pdf(client, id, library) | File::Original(client, id, library)
                if bytes.is_none() =>
            {
                Some(if *library {
                    client.library_bytes(id.clone())
                } else {
                    client.attachment_bytes(id.clone())
                })
            }
            _ => None,
        };
        self.task = Some(cx.spawn_in(w, async move |this, cx| {
            let result = async {
                if let File::Page(client, id) = &file {
                    let data = client
                        .request(
                            vesper_transport::Method::GET,
                            format!("/api/v1/artifacts/{id}"),
                            None,
                        )
                        .recv()
                        .await
                        .map_err(|_| "Disconnected")??;
                    let text = data["body_md"]
                        .as_str()
                        .or(data["summary"].as_str())
                        .filter(|t| !t.is_empty())
                        .ok_or("No text preview available")?;
                    let end = text.floor_char_boundary(text.len().min(64000));
                    return Ok((
                        Content::Text(format!(
                            "{}{}",
                            &text[..end],
                            if end < text.len() {
                                "\n… Preview truncated"
                            } else {
                                ""
                            }
                        )),
                        None,
                        1,
                    ));
                }
                let bytes = match rx {
                    Some(rx) => Some(Arc::new(rx.recv().await.map_err(|_| "Download stopped")??)),
                    None => bytes,
                };
                cx.background_spawn(async move { read_file(file, bytes, page) })
                    .await
            }
            .await;
            let _ = this.update_in(cx, |s, w, cx| {
                s.result = Some(result.map(|(body, pdf, pages)| {
                    s.pdf = pdf;
                    s.pages = pages;
                    body
                }));
                cx.notify();
                w.refresh()
            });
        }));
        w.refresh();
    }
}
impl RenderOnce for Files {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let viewer = Viewer::new(w, cx);
        let state = w.use_keyed_state("file-viewer", cx, |_, _| State::default());
        if !viewer.full && state.read(cx).task.is_some() {
            // Closing a preview should release the decoded file and cancel work.
            state.update(cx, |s, _| *s = State::default());
        }
        let entries = Rc::new(self.entries);
        let count = entries.len();
        if count == 0 {
            return div();
        }
        let open = |n: usize| {
            let v = viewer.clone();
            let state = state.clone();
            let file = entries[n].1.clone();
            move |_: &ClickEvent, w: &mut Window, cx: &mut App| {
                cx.stop_propagation();
                state.update(cx, |s, cx| s.load(n, file.clone(), 0, w, cx));
                v.toggle(w, cx)
            }
        };
        if !viewer.full && self.inline.is_none() {
            let mut strip = div()
                .id("draft-attachments")
                .w_full()
                .flex()
                .gap_2()
                .py_1()
                .overflow_x_scroll();
            for (n, remove) in self.remove.into_iter().enumerate() {
                let (name, file) = &entries[n];
                let image = match file {
                    File::Draft(a) => composer::paste::preview(a),
                    _ => None,
                };
                let tile = Button::new(("preview", n))
                    .ghost()
                    .p_0()
                    .rounded(px(9.))
                    .bg(rgb(style::RAISED))
                    .debug_selector(move || format!("preview-file-{n}"))
                    .accessibility_label(format!("Preview {name}"))
                    .tooltip(format!("Preview {name}"))
                    .on_click(open(n));
                let tile = if let Some(image) = image {
                    tile.w(px(64.))
                        .h(px(56.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .overflow_hidden()
                        .child(
                            image
                                .w(px(64.))
                                .h(px(56.))
                                .object_fit(ObjectFit::Cover)
                                .rounded(px(7.)),
                        )
                } else {
                    let kind = match file {
                        File::Page(..) => "Knowledge".into(),
                        File::Text(_) => "Context".into(),
                        _ => std::path::Path::new(name)
                            .extension()
                            .and_then(|s| s.to_str())
                            .unwrap_or("File")
                            .to_uppercase(),
                    };
                    tile.h(px(44.))
                        .px_2()
                        .pr(px(30.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .icon(Glyph::FileText)
                        .child(
                            div()
                                .max_w(px(140.))
                                .flex()
                                .flex_col()
                                .items_start()
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(name.clone()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(rgb(style::SOFT))
                                        .child(kind),
                                ),
                        )
                };
                strip = strip.child(
                    div()
                        .flex_none()
                        .relative()
                        .group("draft-file")
                        .child(tile)
                        .child(
                            div().absolute().top(px(2.)).right(px(2.)).child(
                                remove
                                    .size(px(18.))
                                    .p_0()
                                    .rounded_full()
                                    .bg(rgb(BG).opacity(0.85))
                                    .opacity(0.)
                                    .group_hover("draft-file", |b| b.opacity(1.))
                                    .focus(|b| b.opacity(1.)),
                            ),
                        ),
                );
            }
            return viewer.wrap(div().w_full().pb_1().child(strip), cx);
        }
        let photo_focus = w.use_keyed_state("photo-focus", cx, |_, cx| {
            (cx.focus_handle(), cx.focus_handle())
        });
        let s = state.read(cx);
        let index = s.index.min(count - 1);
        let (name, file) = &entries[index];
        let operation = |target: usize, page: usize| {
            let state = state.clone();
            let file = entries[target].1.clone();
            move |_: &ClickEvent, w: &mut Window, cx: &mut App| {
                state.update(cx, |s, cx| s.load(target, file.clone(), page, w, cx));
            }
        };
        let menu = {
            let name = name.clone();
            more().dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let name = name.clone();
                menu.item(
                    PopupMenuItem::new("Copy filename").on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(name.clone()))
                    }),
                )
            })
        };
        let inline = match self.inline {
            Some(Inline::Photo { image, sent, hide }) if !viewer.full => {
                let (width, height) =
                    vesper_client_chat::chat::images::png_dimensions(image.bytes())
                        .unwrap_or((320, 240));
                let aspect = width as f32 / height as f32;
                let limit = (width as f32).min(420.).min(280. * aspect).max(44.);
                let (container, button) = photo_focus.read(cx);
                let preview = Button::new("open-photo")
                    .track_focus(button)
                    .ghost()
                    .p_0()
                    .border_0()
                    .w_full()
                    .h_full()
                    .rounded(px(12.))
                    .overflow_hidden()
                    .debug_selector(|| "chat-photo".into())
                    .accessibility_label(format!("Open image {name}"))
                    .tooltip(format!("Open {name}"))
                    .on_click(open(index))
                    .child(
                        img(image)
                            .size_full()
                            .rounded(px(12.))
                            .object_fit(ObjectFit::Contain),
                    );
                let tile = div()
                    .track_focus(container)
                    .group("message-photo")
                    .relative()
                    .w_full()
                    .max_w(px(limit))
                    .aspect_ratio(aspect)
                    .max_h(px((limit / aspect).clamp(44., 280.)))
                    .min_h(px(44.))
                    .child(preview)
                    .child(
                        div()
                            .absolute()
                            .top_1()
                            .right_1()
                            .flex()
                            .gap_1()
                            .when(!container.contains_focused(w, cx), |d| {
                                d.opacity(0.)
                                    .group_hover("message-photo", |d| d.opacity(1.))
                            })
                            .child(*hide)
                            .child(menu),
                    );
                return viewer.wrap(
                    div()
                        .w_full()
                        .flex()
                        .when(sent, |d| d.justify_end())
                        .child(tile),
                    cx,
                );
            }
            Some(Inline::Document(d)) => Some(d),
            _ => None,
        };
        if !viewer.full {
            let meta = if matches!(file, File::Pdf(..)) {
                "PDF"
            } else {
                "Attachment"
            };
            let header = div()
                .flex()
                .items_center()
                .gap_1()
                .p_2()
                .w_full()
                .child(heading(name.clone(), meta, Glyph::FileText))
                .child(
                    Button::new("open-viewer")
                        .small()
                        .ghost()
                        .icon(Glyph::Maximize)
                        .accessibility_label("Fullscreen")
                        .tooltip("Fullscreen")
                        .on_click(open(index)),
                )
                .child(menu);
            let body = div()
                .w_full()
                .flex()
                .flex_col()
                .bg(rgb(SURFACE))
                .rounded(px(13.))
                .child(header)
                .children(inline);
            return viewer.wrap(body, cx);
        }
        let compact = f32::from(viewer.size.width) < 840. * f32::from(w.rem_size()) / 16.;
        let width = f32::from(viewer.size.width).max(1.);
        let height = (f32::from(viewer.size.height) - TOOLBAR_HEIGHT).max(1.);
        let mut controls = div().flex().items_center().gap_1().flex_none();
        let mut stage = div()
            .id("attachment-content")
            .w_full()
            .h(px(height))
            .bg(rgb(BG))
            .overflow_scroll();
        match &s.result {
            None => stage = stage.child("Preparing preview…"),
            Some(Err(reason)) => {
                stage = stage.child(
                    div().p_3().child(*reason).child(
                        Button::new("retry-preview")
                            .label("Retry")
                            .on_click(operation(index, s.page)),
                    ),
                )
            }
            Some(Ok(Content::Text(text))) => {
                stage = stage.child(div().p_3().w_full().text_sm().child(text.clone()))
            }
            Some(Ok(Content::Picture(im, x, y))) => {
                let fit = ((width - 32.) / *x as f32)
                    .min((height - 32.) / *y as f32)
                    .max(f32::EPSILON);
                let ratio = if s.zoom == 0. { fit } else { s.zoom };
                let (x, y) = (*x as f32 * ratio, *y as f32 * ratio);
                stage = stage.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_none()
                        .w(px(width.max(x)))
                        .h(px(height.max(y)))
                        .child(
                            img(im.clone())
                                .flex_none()
                                .debug_selector(|| "attachment-picture".into())
                                .w(px(x))
                                .h(px(y))
                                .object_fit(ObjectFit::Contain),
                        ),
                );
                let target = state.clone();
                controls = controls.child(zoom_menu(s.zoom, fit, compact, move |zoom, w, cx| {
                    target.update(cx, |s, _| s.zoom = zoom);
                    w.refresh()
                }));
            }
        }
        if s.pages > 1 {
            controls = controls
                .child(
                    Button::new("prev-page")
                        .small()
                        .ghost()
                        .icon(Glyph::ChevronLeft)
                        .accessibility_label("Previous page")
                        .tooltip("Previous page")
                        .disabled(s.page <= 1)
                        .on_click(operation(index, s.page.saturating_sub(1))),
                )
                .child(format!("{} / {}", s.page, s.pages))
                .child(
                    Button::new("next-page")
                        .small()
                        .ghost()
                        .icon(Glyph::ChevronRight)
                        .accessibility_label("Next page")
                        .tooltip("Next page")
                        .disabled(s.page >= s.pages)
                        .on_click(operation(index, s.page + 1)),
                )
        }
        let prev = (index + count - 1) % count;
        let next = (index + 1) % count;
        if count > 1 {
            controls = controls
                .child(
                    Button::new("prev-file")
                        .ghost()
                        .small()
                        .icon(Glyph::ChevronLeft)
                        .accessibility_label("Previous attachment")
                        .tooltip("Previous attachment")
                        .on_click(operation(prev, 0)),
                )
                .child(format!("{} of {count}", index + 1))
                .child(
                    Button::new("next-file")
                        .ghost()
                        .small()
                        .icon(Glyph::ChevronRight)
                        .accessibility_label("Next attachment")
                        .tooltip("Next attachment")
                        .on_click(operation(next, 0)),
                )
        }
        let title = div()
            .min_w_0()
            .flex_1()
            .truncate()
            .font_weight(FontWeight::SEMIBOLD)
            .text_sm()
            .child(name.clone());
        let mut bar = toolbar().child(title).child(controls);
        if !compact && let Some(Ok(Content::Picture(_, x, y))) = &s.result {
            bar = bar.child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_right()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(format!("{x} × {y} px")),
            );
        }
        let bar = bar.child(exit_controls(&viewer, menu));
        viewer.wrap_toolbar_keys(bar, div().child(stage), cx, move |key, w, cx| {
            if count > 1 && matches!(key, "left" | "right") {
                let n = if key == "left" { prev } else { next };
                state.update(cx, |s, cx| s.load(n, entries[n].1.clone(), 0, w, cx));
                cx.stop_propagation();
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn chat_photo_opens_whole_image_and_returns_to_thumbnail(cx: &mut TestAppContext) {
        struct Fixture(Arc<Image>);
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().id("sample").w_full().child(Files {
                    entries: vec![("pasted.png".into(), File::Image(self.0.clone()))],
                    remove: vec![],
                    inline: Some(Inline::Photo {
                        image: self.0.clone(),
                        sent: true,
                        hide: Box::new(Button::new("hide").label("Hide")),
                    }),
                })
            }
        }
        let mut data = Cursor::new(Vec::new());
        image::RgbaImage::new(600, 300)
            .write_to(&mut data, image::ImageFormat::Png)
            .unwrap();
        let photo = Arc::new(Image::from_bytes(ImageFormat::Png, data.into_inner()));
        cx.update(gpui_component::init);
        let handle = cx.open_window(size(px(700.), px(560.)), |w, cx| {
            let view = cx.new(|_| Fixture(photo));
            gpui_component::Root::new(view, w, cx)
        });
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        let tile = ui.debug_bounds("chat-photo").unwrap();
        assert!(
            tile.size.width <= px(420.) && tile.right() == px(700.),
            "{tile:?}"
        );
        assert_eq!(tile.size.width, tile.size.height * 2.);
        ui.simulate_click(tile.center(), Default::default());
        ui.run_until_parked();
        let full = ui.debug_bounds("attachment-picture").unwrap();
        assert_eq!(full.size.width, full.size.height * 2.);
        assert!(full.top() >= px(TOOLBAR_HEIGHT) && full.bottom() <= px(560.));
        ui.simulate_keystrokes("escape");
        ui.run_until_parked();
        assert!(ui.debug_bounds("card-overlay").is_none());
        assert_eq!(ui.debug_bounds("chat-photo").unwrap(), tile);
    }

    #[test]
    fn source_is_literal_and_long_unicode_input_is_bounded() {
        let source = format!("<script>example()</script>{}", "🌄".repeat(17000));
        let (Content::Text(text), _, _) = decode_file(source.into_bytes()).unwrap() else {
            panic!("expected literal source")
        };
        assert!(text.starts_with("<script>example()</script>"));
        assert!(text.ends_with("… Preview truncated"));
        assert!(text.len() < 64100);
        assert!(decode_file(vec![1, 0, 3]).is_err());
    }

    #[test]
    fn failed_local_file_can_be_retried_after_it_becomes_available() {
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let file = File::Draft(Attachment::File(path.clone()));
        assert!(read_file(file.clone(), None, 1).is_err());
        std::fs::write(&path, "body { color: violet }").unwrap();
        let result = read_file(file, None, 1);
        std::fs::remove_file(path).unwrap();
        assert!(matches!(result,Ok((Content::Text(text),None,1)) if text.contains("violet")));
    }
}
