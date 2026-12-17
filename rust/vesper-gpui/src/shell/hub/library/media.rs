#[cfg(target_os = "macos")]
use super::player;
use super::*;
use crate::live::media::library_image;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Kind {
    Image,
    Svg,
    Pdf,
    Playback,
}

pub(super) fn kind(it: &Value) -> Option<Kind> {
    let mime = field(it, "content_type")
        .split(';')
        .next()?
        .trim()
        .to_ascii_lowercase();
    let name = field(it, "filename").to_ascii_lowercase();
    match field(it, "kind") {
        "video" | "audio" => Some(Kind::Playback),
        "image" | "diagram" | "file" | "export" | "document" => {
            if mime == "application/pdf" || name.ends_with(".pdf") {
                Some(Kind::Pdf)
            } else if mime == "image/svg+xml" || name.ends_with(".svg") {
                Some(Kind::Svg)
            } else if mime.starts_with("image/") || it["kind"] == "image" {
                Some(Kind::Image)
            } else if mime.starts_with("video/") || mime.starts_with("audio/") {
                Some(Kind::Playback)
            } else {
                None
            }
        }
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct Media {
    task: Option<Task<()>>,
    pub frame: Option<Arc<RenderImage>>,
    pub error: Option<&'static str>,
    pub dimensions: Option<(u32, u32)>,
    pub zoom: u32,
    pub viewport: ScrollHandle,
    #[cfg(target_os = "macos")]
    autoplay: bool,
    pub expanded: bool,
    pub entered_fullscreen: bool,
    pub page: usize,
    pub pages: usize,
    pdf: Option<Arc<Vec<u8>>>,
    #[cfg(target_os = "macos")]
    pub player: Option<player::Player>,
}

enum Loaded {
    Picture(Arc<RenderImage>, (u32, u32), Option<(Arc<Vec<u8>>, usize)>),
    #[cfg(target_os = "macos")]
    Playback(tempfile::NamedTempFile),
}

fn load(kind: Kind, bytes: Arc<Vec<u8>>, page: usize, _mime: &str) -> Result<Loaded, &'static str> {
    match kind {
        Kind::Image | Kind::Svg | Kind::Pdf => {
            let (mut pixels, pdf) = if kind == Kind::Pdf {
                let (png, count) = knowledge::render_pdf_page(&bytes, page, 1440)?;
                (library_image(&png, false)?, Some((bytes, count)))
            } else {
                (library_image(&bytes, kind == Kind::Svg)?, None)
            };
            let dimensions = pixels.dimensions();
            // GPUI uploads BGRA pixels.
            for pixel in pixels.pixels_mut() {
                pixel.0.swap(0, 2)
            }
            let frame = Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]));
            Ok(Loaded::Picture(frame, dimensions, pdf))
        }
        #[cfg(target_os = "macos")]
        Kind::Playback => player::prepare(&bytes, _mime).map(Loaded::Playback),
        #[cfg(not(target_os = "macos"))]
        Kind::Playback => Err("Playback requires macOS"),
    }
}

impl Workspace {
    pub(in crate::shell) fn pause_library(&mut self) {
        #[cfg(target_os = "macos")]
        {
            let m = &mut self.hub.library.media;
            m.autoplay = false;
            if let Some(player) = &m.player {
                player.pause()
            }
        }
    }
    pub(super) fn load_media(&mut self, page: usize, autoplay: bool, w: &mut Window, cx: &mut Cx) {
        let l = &mut self.hub.library;
        let Some(it) = l.detail.as_ref() else { return };
        let Some(kind) = kind(it) else { return };
        let id = string(it, "id");
        let mime = string(it, "content_type");
        let media = &mut l.media;
        #[cfg(target_os = "macos")]
        {
            media.autoplay = autoplay;
        }
        media.page = page;
        media.viewport = ScrollHandle::new();
        media.frame = None;
        media.error = None;
        let pdf = media.pdf.clone();
        let rx = if pdf.is_some() {
            None
        } else {
            self.client.as_ref().map(|c| c.library_bytes(id.clone()))
        };
        let epoch = self.account.epoch;
        // Replacing this task cancels the previous page or item request.
        media.task = Some(cx.spawn_in(w, async move |this, cx| {
            let result = async {
                let bytes = match pdf {
                    Some(bytes) => bytes,
                    None => Arc::new(
                        rx.ok_or("Sign in to load this preview")?
                            .recv()
                            .await
                            .map_err(|_| "Download interrupted")??,
                    ),
                };
                cx.background_executor()
                    .spawn(async move { load(kind, bytes, page, &mime) })
                    .await
            }
            .await;
            let _ = this.update_in(cx, |s, _w, cx| {
                let l = &mut s.hub.library;
                if s.account.epoch != epoch || !l.detail.as_ref().is_some_and(|v| v["id"] == id) {
                    return;
                }
                let m = &mut l.media;
                match result {
                    Ok(Loaded::Picture(frame, dimensions, pdf)) => {
                        m.dimensions = Some(dimensions);
                        m.frame = Some(frame);
                        if let Some((bytes, count)) = pdf {
                            m.pages = count;
                            m.pdf = Some(bytes)
                        }
                    }
                    #[cfg(target_os = "macos")]
                    Ok(Loaded::Playback(file)) => {
                        m.player = player::Player::new(file, _w, cx);
                        if m.player.is_none() {
                            m.error = Some("Couldn’t open the player")
                        }
                    }
                    Err(e) => {
                        m.error = Some(e);
                    }
                };

                cx.notify();
            });
            #[cfg(target_os = "macos")]
            if kind == Kind::Playback {
                for attempt in 0..=100 {
                    let waiting = this
                        .update_in(cx, |s, _, cx| {
                            let active =
                                s.route() == Some(Route::Library) && !s.standalone_pdf_open;
                            let m = &mut s.hub.library.media;
                            let Some(player) = &m.player else {
                                return false;
                            };
                            match player.status() {
                                0 if attempt < 100 => return true,
                                1 => {
                                    if m.autoplay && active {
                                        player.play()
                                    }
                                }
                                _ => {
                                    m.player = None;
                                    m.error = Some("Couldn’t play this media format");
                                    cx.notify()
                                }
                            }
                            false
                        })
                        .unwrap_or(false);
                    if !waiting {
                        break;
                    }
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(100))
                        .await;
                }
            }
            #[cfg(not(target_os = "macos"))]
            let _ = autoplay;
        }));
        cx.notify()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_library_media_without_treating_reader_links_as_videos() {
        assert_eq!(
            kind(&json!({"kind":"video","has_poster":false})),
            Some(Kind::Playback)
        );
        assert_eq!(kind(&json!({"kind":"audio"})), Some(Kind::Playback));
        assert_eq!(kind(&json!({"kind":"link","video_id":"abc"})), None);
        assert_eq!(
            kind(&json!({"kind":"file","content_type":"image/jpeg"})),
            Some(Kind::Image)
        );
        assert_eq!(
            kind(&json!({"kind":"export","filename":"NOTES.PDF"})),
            Some(Kind::Pdf)
        );
        assert_eq!(
            kind(&json!({"kind":"file","content_type":"Application/PDF; charset=binary"})),
            Some(Kind::Pdf)
        );
        assert_eq!(
            kind(&json!({"kind":"diagram","content_type":"image/svg+xml"})),
            Some(Kind::Svg)
        );
        assert_eq!(
            kind(&json!({"kind":"file","content_type":"text/plain"})),
            None
        );
    }

    #[test]
    fn original_dimensions_survive_thumbnail_limits_and_corrupt_images_fail() {
        let png = resvg::tiny_skia::Pixmap::new(1920, 36)
            .unwrap()
            .encode_png()
            .unwrap();
        let Ok(Loaded::Picture(_, dims, None)) = load(Kind::Image, Arc::new(png), 1, "image/png")
        else {
            panic!("missing full frame")
        };
        assert_eq!(dims, (1920, 36));
        assert!(load(Kind::Image, Arc::new(vec![0; 32]), 1, "image/png").is_err());
    }

    #[test]
    fn library_pdf_render_keeps_original_bytes_for_page_changes() {
        let sample=Arc::new(b"%PDF-1.4\n1 0 obj << /Type /Page >> stream\nBT (First) Tj ET\nendstream endobj\n2 0 obj << /Type /Page >> stream\nBT (Last) Tj ET\nendstream endobj\n%%EOF".to_vec());
        let Ok(Loaded::Picture(_, _, Some((bytes, count)))) =
            load(Kind::Pdf, sample.clone(), 1, "application/pdf")
        else {
            panic!("missing first page")
        };
        assert_eq!(count, 2);
        assert!(Arc::ptr_eq(&bytes, &sample));
        assert!(load(Kind::Pdf, bytes, 2, "application/pdf").is_ok());
        assert!(load(Kind::Pdf, sample, 3, "application/pdf").is_err());
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn media_staging_is_scoped_to_the_player() {
        let file = player::prepare(b"sample", "video/quicktime").unwrap();
        let path = file.path().to_owned();
        assert_eq!(std::fs::read(&path).unwrap(), b"sample");
        assert_eq!(path.extension().unwrap(), "mov");
        drop(file);
        assert!(!path.exists());
        assert!(player::prepare(b"#EXTM3U", "video/mp4").is_err());
    }
}
