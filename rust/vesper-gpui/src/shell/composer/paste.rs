use super::*;
use crate::live::Attachment;

pub(in crate::shell) fn preview(file: &Attachment) -> Option<Img> {
    match file {
        Attachment::Paste { image, .. } => image.clone().map(img),
        Attachment::File(path) => is_image(path).then(|| img(path.clone())),
    }
}
fn is_image(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp" | "gif" | "tiff" | "tif" | "bmp"
            )
        })
}

impl Workspace {
    pub(in crate::shell) fn paste_handler(
        &self,
        i: usize,
        cx: &Context<Self>,
    ) -> impl Fn(&ClipboardItem, &mut Window, &mut App) -> bool + use<> {
        let owner = cx.weak_entity();
        move |item, w, cx| {
            owner
                .update(cx, |ws, cx| ws.paste_image(i, item, w, cx))
                .unwrap_or(false)
        }
    }
    fn paste_image(
        &mut self,
        i: usize,
        item: &ClipboardItem,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let d = &mut self.pages[i];
        if d.session.is_none() && d.route != Some(Route::Home) {
            return false;
        }
        let paths = item
            .entries
            .iter()
            .filter_map(|e| match e {
                ClipboardEntry::ExternalPaths(p) => Some(p.paths()),
                _ => None,
            })
            .flatten()
            .filter(|p| is_image(p))
            .cloned()
            .collect::<Vec<_>>();
        let image = item.entries.iter().find_map(|e| match e {
            ClipboardEntry::Image(image) => Some(image),
            _ => None,
        });
        if paths.is_empty() && image.is_none() {
            return false;
        }
        if d.deleted || d.archived || d.editing || d.session.as_ref().is_some_and(|s| s.busy) {
            d.notice = Some("Paste images into an idle chat before sending.".into());
        } else if d.options.files.len() + d.pasting >= 5 {
            d.notice = Some("Attach up to five files per message".into());
        } else if !paths.is_empty() {
            d.add_files(paths);
        } else if let Some(image) = image {
            if image.bytes().len() > Attachment::LIMIT {
                d.notice = Some("Paste an image smaller than 25 MB".into());
            } else {
                let bytes = image.bytes().to_vec();
                let epoch = self.account.epoch;
                d.pasting += 1;
                let job = cx.background_spawn(async move { Attachment::pasted(bytes) });
                cx.spawn_in(w, async move |owner, cx| {
                    let result = job.await;
                    let _ = owner.update_in(cx, |ws, _, cx| {
                        let Some(d) = ws.pages.get_mut(i) else { return };
                        d.pasting = d.pasting.saturating_sub(1);
                        if epoch == ws.account.epoch && !d.deleted {
                            match result {
                                Ok(file) if d.options.files.len() < 5 => d.options.files.push(file),
                                Ok(_) => {
                                    d.notice = Some("Attach up to five files per message".into())
                                }
                                Err(e) => d.notice = Some(e.into()),
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        cx.notify();
        true
    }

    pub(in crate::shell) fn attachments(&self, i: usize, cx: &Context<Self>) -> Div {
        let d = &self.pages[i];
        let locked = d.session.as_ref().is_some_and(|s| s.busy);
        div()
            .flex()
            .flex_wrap()
            .gap_1()
            .when(d.pasting > 0, |v| v.child("Preparing image…"))
            .children(d.options.files.iter().enumerate().map(|(n, file)| {
                let name = file.name().chars().take(32).collect::<String>();
                Button::new(("remove", n))
                    .small()
                    .h(px(34.))
                    .accessibility_label(format!("Remove {name}"))
                    .when_some(preview(file), |b, p| {
                        b.child(p.size(px(26.)).object_fit(ObjectFit::Cover).rounded_md())
                    })
                    .child(div().text_xs().child(name))
                    .child(Icon::new(IconName::Close).size(px(12.)))
                    .disabled(locked)
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        ws.pages[i].options.files.remove(n);
                        cx.notify();
                    }))
            }))
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn paste_attaches_an_image_without_replacing_the_text(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1100.), px(800.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.pages[0].session = Some(Session::fixture());
            s.navigate(0, w, cx);
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let view = view.unwrap();
    cx.run_until_parked();
    cx.write_to_clipboard(ClipboardItem::new_string("Describe this".into()));
    cx.simulate_keystrokes(handle.into(), "secondary-v");
    let mut bytes = std::io::Cursor::new(vec![]);
    image::DynamicImage::new_rgb8(4, 4)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
        ImageFormat::Png,
        bytes.into_inner(),
    )));
    for _ in 0..6 {
        cx.simulate_keystrokes(handle.into(), "secondary-v");
        cx.run_until_parked();
    }
    cx.read(|cx| {
        let d = &view.read(cx).pages[0];
        assert_eq!(d.editor.read(cx).value().as_ref(), "Describe this");
        assert_eq!(d.options.files.len(), 5);
        assert!(
            d.options
                .files
                .iter()
                .all(|f| matches!(f, Attachment::Paste { image: Some(_), .. }))
        );
        assert!(d.notice.is_some());
    });
}
