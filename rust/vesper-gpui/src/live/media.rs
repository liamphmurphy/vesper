//! Bounded, authenticated previews of Vesper content.
//! Never attach credentials to a URL taken directly from Markdown or a capture.
use super::*;
use std::io::Cursor;
use vesper_client_api::client::api_auth_header;

pub enum Preview {
    Png(Vec<u8>),
    Text(String),
}

// Keep credentials confined to canonical attachment and Library routes.
pub(crate) fn document_resource(path: &str) -> Option<(&str, bool)> {
    let (id, library) = if let Some(id) = path.strip_prefix("/api/v1/knowledge/assets/") {
        (id, false)
    } else {
        (
            path.strip_prefix("/api/v1/library/")?
                .strip_suffix("/content")?,
            true,
        )
    };
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        .then_some((id, library))
}

pub fn attachment_path(file: &Value) -> Option<String> {
    let id = file["id"].as_str()?;
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    let regular = format!("/api/v1/chat-attachments/{id}/content");
    match file["url"].as_str() {
        None => Some(regular),
        Some(url) if url == regular || url == format!("/api/v1/library/{id}/content") => {
            Some(url.to_string())
        }
        _ => None,
    }
}

pub const MAX_HTML: usize = 1024 * 1024;

pub fn assistant_html(file: &Value, role: &str) -> Option<String> {
    let mime = file["content_type"].as_str()?.split(';').next()?.trim();
    let name = file["filename"].as_str()?.to_ascii_lowercase();
    (role == "assistant"
        && (mime.eq_ignore_ascii_case("text/html")
            || (matches!(mime, "application/octet-stream" | "text/plain")
                && (name.ends_with(".html") || name.ends_with(".htm")))))
    .then(|| attachment_path(file))?
}

pub(super) enum PreviewKind {
    Image,
    Html,
    Source(String),
}

pub(super) async fn preview(
    app: &VesperAppRuntime,
    path: &str,
    kind: PreviewKind,
) -> Result<Preview> {
    let html = matches!(kind, PreviewKind::Html);
    let max = if html { MAX_HTML } else { 25 * 1024 * 1024 };
    let client = app.http();
    let auth = api_auth_header(client.auth().ok_or("Not signed in")?.clone());
    let url = format!("{}{path}", client.base_url().trim_end_matches('/'));
    let request = if let PreviewKind::Source(raw) = kind {
        client
            .raw_client()
            .post(url)
            .json(&serde_json::json!({"url":raw}))
    } else if path
        .strip_prefix("/api/v1/desktops/")
        .and_then(|p| p.strip_suffix("/screenshot"))
        .is_some_and(|id| {
            !id.is_empty()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
    {
        client.raw_client().post(url)
    } else {
        client.raw_client().get(url)
    };
    let mut response = request
        .header(auth.name, auth.value)
        .send()
        .await
        .map_err(|_| "Cannot fetch preview")?;
    if !response.status().is_success() {
        return Err("Attachment unavailable");
    }
    let content = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let mut bytes = vec![];
    while let Some(chunk) = response.chunk().await.map_err(|_| "Interrupted preview")? {
        if bytes.len() + chunk.len() > max {
            return Err("Too large to preview");
        }
        bytes.extend_from_slice(&chunk);
    }
    if html {
        return String::from_utf8(bytes)
            .map(Preview::Text)
            .map_err(|_| "Invalid HTML encoding");
    }
    let path_is_library = matches!(document_resource(path), Some((_, true)));
    let artifact = path.starts_with("/api/v1/artifacts/") && path.ends_with("/content");
    tokio::task::spawn_blocking(move || {
        if (artifact || path_is_library)
            && (content.starts_with("image/svg+xml")
                || std::str::from_utf8(&bytes).is_ok_and(|s| s.trim_start().starts_with("<svg")))
        {
            return mockup(&bytes);
        }
        decode(&content, bytes)
    })
    .await
    .map_err(|_| "Preview failed")?
}

fn decode(content: &str, data: Vec<u8>) -> Result<Preview> {
    if content.starts_with("text/") || content.starts_with("application/json") {
        return Ok(Preview::Text(
            String::from_utf8_lossy(&data).chars().take(5000).collect(),
        ));
    }
    let frame = raster(&data)?;
    let mut out = Cursor::new(Vec::new());
    frame
        .thumbnail(frame.width().min(1280), frame.height().min(900))
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|_| "Could not create preview")?;
    Ok(Preview::Png(out.into_inner()))
}

// Decode once off the UI thread. The detail page must never upscale a grid thumbnail.
pub(crate) fn library_image(data: &[u8], svg: bool) -> Result<image::RgbaImage> {
    let frame = if svg {
        let Preview::Png(png) = mockup(data)? else {
            return Err("Invalid artwork");
        };
        raster(&png)?
    } else {
        raster(data)?
    };
    Ok(frame.into_rgba8())
}

fn raster(data: &[u8]) -> Result<image::DynamicImage> {
    let reader = image::ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .map_err(|_| "Unreadable image")?;
    if !matches!(
        reader.format(),
        Some(
            image::ImageFormat::Png
                | image::ImageFormat::Jpeg
                | image::ImageFormat::Gif
                | image::ImageFormat::WebP
        )
    ) {
        return Err("No inline preview for this file type");
    }
    let (width, height) = reader.into_dimensions().map_err(|_| "Invalid dimensions")?;
    if width.saturating_mul(height) > 24_000_000 || width.max(height) > 16384 {
        return Err("Image too large to preview");
    }
    image::load_from_memory(data).map_err(|_| "Could not decode image")
}

// Rasterize versioned artwork and local diagram frames. Disable usvg's default filesystem lookup
// and nested SVG resolution, including in data URLs.
pub(crate) fn mockup(bytes: &[u8]) -> Result<Preview> {
    use std::sync::{Arc, OnceLock};
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    let fonts = FONTS.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        db.set_sans_serif_family(if cfg!(target_os = "macos") {
            "Helvetica Neue"
        } else {
            "DejaVu Sans"
        });
        Arc::new(db)
    });
    let pixels = std::sync::Mutex::new(24_000_000u32);
    let opts = usvg::Options {
        fontdb: fonts.clone(),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_string: Box::new(|_, _| None),
            resolve_data: Box::new(|mime, data, _| {
                let reader = image::ImageReader::new(Cursor::new(data.as_slice()))
                    .with_guessed_format()
                    .ok()?;
                let format = reader.format()?;
                let (w, h) = reader.into_dimensions().ok()?;
                let mut remaining = pixels.lock().ok()?;
                *remaining = remaining.checked_sub(w.checked_mul(h)?)?;
                match (mime, format) {
                    ("image/png", image::ImageFormat::Png) => Some(usvg::ImageKind::PNG(data)),
                    ("image/jpeg", image::ImageFormat::Jpeg) => Some(usvg::ImageKind::JPEG(data)),
                    ("image/gif", image::ImageFormat::Gif) => Some(usvg::ImageKind::GIF(data)),
                    ("image/webp", image::ImageFormat::WebP) => Some(usvg::ImageKind::WEBP(data)),
                    _ => None,
                }
            }),
        },
        ..Default::default()
    };
    let source = std::str::from_utf8(bytes).map_err(|_| "Invalid SVG")?;
    let tree = usvg::Tree::from_str(source, &opts).map_err(|_| "Invalid SVG")?;
    let size = tree.size();
    let scale = (1600. / size.width()).min(1800. / size.height()).min(2.);
    let mut pixmap = resvg::tiny_skia::Pixmap::new(
        (size.width() * scale).ceil() as u32,
        (size.height() * scale).ceil() as u32,
    )
    .ok_or("Invalid size")?;
    resvg::render(
        &tree,
        usvg::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Ok(Preview::Png(
        pixmap.encode_png().map_err(|_| "Cannot render SVG")?,
    ))
}

#[test]
fn rasterizes_versioned_mockups_with_bounded_dimensions() {
    let Preview::Png(bytes) = mockup(br#"<svg xmlns="http://www.w3.org/2000/svg" width="4000" height="100"><rect width="4000" height="100" fill="red"/></svg>"#).unwrap() else { panic!() };
    let image = image::load_from_memory(&bytes).unwrap().to_rgb8();
    assert_eq!(image.dimensions(), (1600, 40));
    assert_eq!(image.get_pixel(50, 10).0, [255, 0, 0]);
    assert!(mockup(b"<html/>").is_err());
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg(target_os = "macos")]
    fn html_is_confined_to_assistant_attachments() {
        let mut file = json!({"id":"x","filename":"example.html","url":"/api/v1/library/x/content","content_type":"text/html; charset=utf-8"});
        assert_eq!(
            assistant_html(&file, "assistant").as_deref(),
            Some("/api/v1/library/x/content")
        );
        assert!(assistant_html(&file, "user").is_none());
        file["url"] = json!("file:///tmp/example.html");
        assert!(assistant_html(&file, "assistant").is_none());
    }
    #[test]
    fn only_matching_content_routes_are_allowed() {
        for url in [
            "https://example.org/a",
            "/api/v1/library/b/content",
            "/api/v1/library/a/content?x",
            "../x",
        ] {
            assert_eq!(attachment_path(&json!({"id":"a","url":url})), None);
        }
        assert!(attachment_path(&json!({"id":"../foo"})).is_none());
        assert!(attachment_path(&json!({"id":"a","url":"/api/v1/library/a/content"})).is_some());
    }
    #[test]
    fn preview_is_a_static_raster_or_literal_text() {
        assert!(decode("image/png", b"<svg/>".to_vec()).is_err());
        assert!(
            matches!(decode("text/plain",b"**Hello**".to_vec()),Ok(Preview::Text(s)) if s=="**Hello**")
        );
        let mut bytes = Cursor::new(vec![]);
        image::DynamicImage::new_rgb8(3, 2)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        assert!(matches!(
            decode("image/png", bytes.into_inner()),
            Ok(Preview::Png(..))
        ));
    }
}
