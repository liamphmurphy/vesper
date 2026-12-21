//! Work only with the authenticated pixels already displayed in this gallery.
//! Selecting a photo never initiates a download or a send.
use super::*;
use crate::live::Attachment;

#[derive(Clone, Copy)]
pub(super) struct Region(pub Point<f32>, pub Point<f32>);
impl Region {
    pub(super) fn rect(self) -> (f32, f32, f32, f32) {
        let (a, b) = (self.0, self.1);
        (
            a.x.min(b.x),
            a.y.min(b.y),
            (a.x - b.x).abs(),
            (a.y - b.y).abs(),
        )
    }
    fn crop(self, image: &Image) -> Option<Attachment> {
        let (x, y, w, h) = self.rect();
        let mut reader = image::ImageReader::new(std::io::Cursor::new(image.bytes()))
            .with_guessed_format()
            .ok()?;
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(128 * 1024 * 1024);
        reader.limits(limits);
        let frame = reader.decode().ok()?;
        let (width, height) = (frame.width(), frame.height());
        let left = (width as f32 * x) as u32;
        let top = (height as f32 * y) as u32;
        let dx = ((w * width as f32).round() as u32).min(width.saturating_sub(left));
        let dy = ((h * height as f32).round() as u32).min(height.saturating_sub(top));
        if dx < 2 || dy < 2 {
            return None;
        }
        let mut bytes = std::io::Cursor::new(Vec::new());
        frame
            .crop_imm(left, top, dx, dy)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .ok()?;
        Attachment::pasted(bytes.into_inner()).ok()
    }
}

#[derive(Clone)]
pub(super) struct Target {
    pub image: Arc<Image>,
    source: String,
    caption: String,
    region: Option<Region>,
}

impl Photo {
    pub(super) fn target(&self, region: Option<Region>) -> Option<Target> {
        Some(Target {
            image: self.picture.clone().ready()?,
            source: self.link()?.to_owned(),
            caption: self.caption(),
            region,
        })
    }
}

fn add_sources(d: &mut Document, targets: &[Target]) -> bool {
    let before = d.options.context_refs.len();
    for t in targets {
        let region = t
            .region
            .map(|rect| {
                let (x, y, dx, dy) = rect.rect();
                format!(
                    " · region from {:.0}%, {:.0}% to {:.0}%, {:.0}%",
                    x * 100.,
                    y * 100.,
                    (x + dx) * 100.,
                    (y + dy) * 100.
                )
            })
            .unwrap_or_default();
        let excerpt = format!("Photo · {}{region}\n{}", t.caption, t.source);
        if !d.add_excerpt(&t.caption, &excerpt) {
            d.options.context_refs.truncate(before);
            return false;
        }
    }
    d.notice = Some("Image support unavailable. Added photo sources and captions only.".into());
    true
}

fn prepare_crop(d: &mut Document, image: Arc<Image>, region: Region, cx: &mut Context<Workspace>) {
    d.pasting += 1;
    let editor = d.editor.entity_id();
    let job = cx.background_spawn(async move { region.crop(&image) });
    cx.spawn(async move |owner, cx| {
        let file = job.await;
        let _ = owner.update(cx, |ws, cx| {
            let Some(doc) = ws
                .pages
                .iter_mut()
                .find(|doc| doc.editor.entity_id() == editor)
            else {
                return;
            };
            doc.pasting = doc.pasting.saturating_sub(1);
            if !doc.deleted
                && !doc.archived
                && !doc.editing
                && let Some(file) = file
                && doc.options.files.len() < 5
            {
                doc.options.files.push(file);
            } else {
                doc.notice = Some(
                    "Couldn’t attach this region. Select a larger area or use the full photo."
                        .into(),
                );
            }
            cx.notify();
        });
    })
    .detach();
}

fn attach(d: &mut Document, targets: &[Target], cx: &mut Context<Workspace>) -> bool {
    // Check the complete comparison before changing the draft.
    let mut files = Vec::<Attachment>::new();
    let crop = targets
        .iter()
        .find_map(|t| t.region.map(|r| (t.image.clone(), r)));
    for target in targets.iter().filter(|t| t.region.is_none()) {
        let Ok(file) = Attachment::pasted(target.image.bytes().to_vec()) else {
            d.notice =
                Some("This preview cannot be attached. Open its source for the original.".into());
            return false;
        };
        if !d
            .options
            .files
            .iter()
            .chain(&files)
            .any(|v| v.name() == file.name())
        {
            files.push(file);
        }
    }
    if d.options.files.len() + d.pasting + files.len() + usize::from(crop.is_some()) > 5 {
        d.notice = Some("Choose up to five images including existing attachments.".into());
        return false;
    }
    d.options.files.extend(files);
    if let Some((image, region)) = crop {
        prepare_crop(d, image, region, cx);
    }
    true
}

pub(super) fn ask(
    button: Button,
    reply: &Reply,
    targets: Vec<Target>,
    prompt: &'static str,
    viewer: Option<viewer::Viewer>,
) -> Button {
    let reply = reply.clone();
    button
        .disabled(targets.is_empty())
        .on_click(move |_, w, cx| {
            cx.stop_propagation();
            if let Some(viewer) = &viewer {
                viewer.toggle(w, cx)
            }
            reply.update_draft(w, cx, |d, vision, w, cx| {
                let added = if vision {
                    attach(d, &targets, cx)
                } else {
                    add_sources(d, &targets)
                };
                if added && !prompt.is_empty() {
                    d.editor.update(cx, |e, cx| {
                        let mut draft = e.value().to_string();
                        if !draft.is_empty() {
                            draft.push_str("\n\n")
                        }
                        draft.push_str(prompt);
                        e.set_value(draft, w, cx);
                    });
                }
            });
        })
}

#[cfg(test)]
#[test]
fn reversed_crop_uses_original_pixels_and_rejects_clicks() {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(64, 32)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    let image = Image::from_bytes(gpui::ImageFormat::Png, bytes.into_inner());
    let r = Region(point(0.75, 0.5), point(0.25, 0.25));
    let Attachment::Paste {
        image: Some(image), ..
    } = r.crop(&image).unwrap()
    else {
        panic!()
    };
    assert_eq!(
        image::load_from_memory(image.bytes())
            .unwrap()
            .to_rgb8()
            .dimensions(),
        (32, 8)
    );
    assert!(Region(r.0, r.0).crop(&image).is_none());
}
