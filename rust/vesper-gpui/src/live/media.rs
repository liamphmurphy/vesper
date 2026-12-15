//! Preview only the two content routes the server returns for chat captures.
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

pub(super) async fn preview(app: &VesperAppRuntime, path: &str) -> Result<Preview> {
    const MAX: usize = 25 * 1024 * 1024;
    let client = app.http();
    let auth = api_auth_header(client.auth().ok_or("Not signed in")?.clone());
    let url = format!("{}{path}", client.base_url().trim_end_matches('/'));
    let request = if path
        .strip_prefix("/api/v1/desktops/")
        .and_then(|p| p.strip_suffix("/screenshot"))
        .is_some_and(|id| {
            !id.is_empty()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        }) {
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
        if bytes.len() + chunk.len() > MAX {
            return Err("Too large to preview");
        }
        bytes.extend_from_slice(&chunk);
    }
    tokio::task::spawn_blocking(move || decode(&content, bytes))
        .await
        .map_err(|_| "Preview failed")?
}

fn decode(content: &str, data: Vec<u8>) -> Result<Preview> {
    if content.starts_with("text/") || content.starts_with("application/json") {
        return Ok(Preview::Text(
            String::from_utf8_lossy(&data).chars().take(5000).collect(),
        ));
    }
    let reader = image::ImageReader::new(Cursor::new(&data))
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
    let frame = image::load_from_memory(&data).map_err(|_| "Could not decode image")?;
    let mut out = Cursor::new(Vec::new());
    frame
        .thumbnail(width.min(1280), height.min(900))
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|_| "Could not create preview")?;
    Ok(Preview::Png(out.into_inner()))
}
#[cfg(test)]
mod tests {
    use super::*;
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
