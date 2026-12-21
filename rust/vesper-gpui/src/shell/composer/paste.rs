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
            .cloned()
            .collect::<Vec<_>>();
        let image = item.entries.iter().find_map(|e| match e {
            ClipboardEntry::Image(image) => Some(image),
            _ => None,
        });
        if paths.is_empty() && image.is_none() {
            return false;
        }
        if d.deleted || d.archived || d.editing {
            d.notice = Some("Finish editing or open a writable chat to paste attachments.".into());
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
        let locked = d.deleted || d.archived;
        use viewer::files::{File, Files};
        let mut entries: Vec<_> = d
            .options
            .files
            .iter()
            .map(|file| (file.name().to_owned(), File::Draft(file.clone())))
            .collect();
        let mut remove: Vec<_> = d
            .options
            .files
            .iter()
            .enumerate()
            .map(|(n, file)| {
                let name = file.name().to_string();
                Button::new(("remove", n))
                    .small()
                    .ghost()
                    .rounded_full()
                    .bg(rgb(BG))
                    .icon(IconName::Close)
                    .accessibility_label(format!("Remove {name}"))
                    .tooltip(format!("Remove {name}"))
                    .debug_selector(move || format!("remove-file-{n}"))
                    .disabled(locked)
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        let d = &mut ws.pages[i];
                        if d.options.files.get(n).is_some_and(|f| f.name() == name) {
                            d.options.files.remove(n);
                            d.editor.update(cx, |s, cx| s.focus(w, cx));
                            cx.notify()
                        }
                    }))
            })
            .collect();
        for (index, r) in d.options.context_refs.iter().enumerate() {
            let key = context::chip_key(r);
            let title = if r["kind"] == excerpts::EXCERPT {
                r["title"].as_str().unwrap_or("Excerpt").to_owned()
            } else {
                d.ctx_picker.labels.get(&key).unwrap_or(&key).clone()
            };
            let file = match (r["kind"].as_str(), r["id"].as_str(), self.client.clone()) {
                (Some(excerpts::EXCERPT), _, _) => {
                    File::Text(r["text"].as_str().unwrap_or_default().to_string())
                }
                (Some("page" | "artifact"), Some(id), Some(client))
                    if !id.is_empty()
                        && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') =>
                {
                    File::Page(client, id.into())
                }
                _ => File::Text(format!(
                    "{title}\n{}",
                    r["key"].as_str().or(r["id"].as_str()).unwrap_or_default()
                )),
            };
            entries.push((title.clone(), file));
            remove.push(
                Button::new(("context-chip", index))
                    .small()
                    .ghost()
                    .rounded_full()
                    .bg(rgb(BG))
                    .icon(IconName::Close)
                    .accessibility_label(format!("Remove {title}"))
                    .tooltip(format!("Remove {title}"))
                    .disabled(locked)
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        let d = &mut ws.pages[i];
                        d.options
                            .context_refs
                            .retain(|v| context::chip_key(v) != key);
                        d.ctx_picker.labels.remove(&key);
                        d.editor.update(cx, |s, cx| s.focus(w, cx));
                        cx.notify()
                    })),
            );
        }
        div()
            .w_full()
            .when(d.pasting > 0, |v| v.child("Preparing image…"))
            .child(div().id(("attachment-strip", i)).child(Files {
                entries,
                remove,
                inline: None,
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
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    let tile = ui.debug_bounds("preview-file-0").unwrap();
    ui.simulate_click(tile.center(), Modifiers::default());
    ui.run_until_parked();
    assert_eq!(
        ui.debug_bounds("card-overlay").unwrap().size,
        size(px(1100.), px(800.))
    );
    ui.simulate_keystrokes("right escape");
    ui.run_until_parked();
    assert!(ui.debug_bounds("card-overlay").is_none());
    ui.read(|cx| {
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
