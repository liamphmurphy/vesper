//! Gemini Omni video generation via the Interactions REST API.
//! Ported from `server/internal/media/providers/gemini/video.go`.

use std::time::Duration;

use base64::Engine as _;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use url::Url;

use crate::media::errors::{ErrorKind, ProviderError};
use crate::media::provider::{
    VideoClip, VideoFrame, VideoGenerator, VideoProgress, VideoProgressFn, VideoRequest,
};
use crate::media::sniff::generated_image_type;

use super::{
    GeminiProvider, InteractionResponse, MODEL_GEMINI_OMNI_12_FLASH, MediaContent, PROVIDER_ID,
    parse_retry_after, truncate_err,
};

pub const DEFAULT_VIDEO_MODEL: &str = MODEL_GEMINI_OMNI_12_FLASH;
const MAX_VIDEO_PAYLOAD_SIZE: usize = 64 << 20; // 64 MiB

impl GeminiProvider {
    fn resolve_video_model(&self, req: &VideoRequest) -> String {
        if !req.model.trim().is_empty() {
            return req.model.trim().to_owned();
        }
        let cfg_m = self.cfg.setting(&self.desc, "video_model");
        if !cfg_m.trim().is_empty() {
            return cfg_m.trim().to_owned();
        }
        DEFAULT_VIDEO_MODEL.to_owned()
    }

    async fn download_video_uri(&self, raw_uri: &str) -> Result<(Vec<u8>, String), ProviderError> {
        let parsed = Url::parse(raw_uri).map_err(|_| {
            ProviderError::new(
                PROVIDER_ID,
                ErrorKind::Unknown,
                "Gemini returned an invalid video URI.",
            )
        })?;
        if parsed.scheme() != "http" && parsed.scheme() != "https" {
            return Err(ProviderError::new(
                PROVIDER_ID,
                ErrorKind::Unknown,
                format!(
                    "Gemini returned an unsupported video URI scheme (\"{}\").",
                    parsed.scheme()
                ),
            ));
        }

        let mut req = self.http.get(raw_uri);
        if !self.api_key.is_empty() && self.should_attach_api_key(&parsed) {
            req = req.header("x-goog-api-key", &self.api_key);
        }
        let mut resp = req.send().await.map_err(|e| self.map_transport_error(e))?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            let retry_after = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .map(parse_retry_after)
                .unwrap_or(Duration::ZERO);
            let body = resp.text().await.unwrap_or_default();
            return Err(self.map_video_download_error(status, retry_after, &body));
        }
        let ct = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();

        let mut buf = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| self.map_transport_error(e))?
        {
            if buf.len() + chunk.len() > MAX_VIDEO_PAYLOAD_SIZE {
                return Err(ProviderError::new(
                    PROVIDER_ID,
                    ErrorKind::Unknown,
                    format!(
                        "Gemini video payload exceeds the {MAX_VIDEO_PAYLOAD_SIZE} byte limit."
                    ),
                ));
            }
            buf.extend_from_slice(&chunk);
        }
        Ok((buf, ct))
    }

    fn map_video_download_error(
        &self,
        status: u16,
        retry_after: Duration,
        body: &str,
    ) -> ProviderError {
        let cleaned = self.scrub(body.trim());
        let lower = cleaned.to_ascii_lowercase();
        let (kind, friendly) = if status == 401 || status == 403 {
            (
                ErrorKind::Auth,
                "Gemini rejected this API key or billing is disabled while downloading the video."
                    .to_owned(),
            )
        } else if status == 429 || lower.contains("resource_exhausted") || lower.contains("quota") {
            (
                ErrorKind::Quota,
                "Gemini quota or monthly credit limit reached (429).".to_owned(),
            )
        } else if status >= 500 || status == 408 {
            (
                ErrorKind::Unavailable,
                format!("Gemini video download returned HTTP {status}. Try again in a moment."),
            )
        } else if cleaned.is_empty() {
            (
                ErrorKind::Unknown,
                format!("Gemini video download failed with HTTP {status}."),
            )
        } else {
            (ErrorKind::Unknown, truncate_err(&cleaned))
        };
        ProviderError {
            provider: PROVIDER_ID.to_owned(),
            kind,
            http_status: status,
            retry_after,
            message: friendly,
            detail: Some(format!("http {status}: {}", truncate_err(&cleaned))),
        }
    }
}

impl VideoGenerator for GeminiProvider {
    fn generate_video<'a>(
        &'a self,
        req: VideoRequest,
        on_progress: Option<VideoProgressFn>,
    ) -> BoxFuture<'a, Result<VideoClip, ProviderError>> {
        Box::pin(async move {
            let prompt = req.prompt.trim();
            if prompt.is_empty() {
                return Err(ProviderError::new(
                    PROVIDER_ID,
                    ErrorKind::Unknown,
                    "A video prompt is required.",
                ));
            }

            let input = build_video_input(&req, prompt)?;
            let model = self.resolve_video_model(&req);
            let prev_id = req.previous_interaction_id.trim();

            let mut vrf = serde_json::Map::new();
            vrf.insert("type".to_owned(), json!("video"));
            vrf.insert("delivery".to_owned(), json!("inline"));
            if !req.aspect_ratio.trim().is_empty() {
                vrf.insert("aspect_ratio".to_owned(), json!(req.aspect_ratio.trim()));
            }
            if req.duration_sec > 0 {
                vrf.insert(
                    "duration".to_owned(),
                    json!(format!("{}s", req.duration_sec)),
                );
            }

            let mut body = serde_json::Map::new();
            body.insert("model".to_owned(), json!(model));
            body.insert("input".to_owned(), input);
            body.insert("response_format".to_owned(), Value::Object(vrf));

            if !prev_id.is_empty() {
                body.insert("previous_interaction_id".to_owned(), json!(prev_id));
            } else {
                let task = infer_video_task(&req);
                body.insert(
                    "generation_config".to_owned(),
                    json!({ "video_config": { "task": task } }),
                );
            }

            if let Some(ref cb) = on_progress {
                cb(VideoProgress {
                    percent: 20,
                    note: "Sending request to Gemini · Omni…".to_owned(),
                });
            }

            let mut inter = self.create_interaction(&Value::Object(body)).await?;
            let mut progress_pct = 35;

            while inter.status == "in_progress" || inter.status == "queued" {
                let id = inter
                    .id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ProviderError::new(
                            PROVIDER_ID,
                            ErrorKind::Unknown,
                            "Gemini returned an in-progress interaction without an ID.",
                        )
                    })?
                    .to_owned();
                if let Some(ref cb) = on_progress {
                    if progress_pct < 80 {
                        progress_pct += 10;
                    }
                    cb(VideoProgress {
                        percent: progress_pct,
                        note: "Generating video with Gemini · Omni…".to_owned(),
                    });
                }
                tokio::time::sleep(self.opts.poll_interval).await;
                inter = self.get_interaction(&id).await?;
            }

            if !inter.status.is_empty() && inter.status != "completed" {
                return Err(self.interaction_error_for(&inter, "video"));
            }

            let Some(video) = extract_video(&inter) else {
                if !inter.errors.is_empty() {
                    return Err(self.interaction_error_for(&inter, "video"));
                }
                return Err(ProviderError::new(
                    PROVIDER_ID,
                    ErrorKind::Unknown,
                    "Gemini completed without returning any video data.",
                ));
            };

            let (raw, fetched_ct) = if let Some(encoded) = video
                .data
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let max_b64 = (MAX_VIDEO_PAYLOAD_SIZE / 3 + 1) * 4 + 4;
                if encoded.len() > max_b64 {
                    return Err(ProviderError::new(
                        PROVIDER_ID,
                        ErrorKind::Unknown,
                        format!(
                            "Gemini video payload exceeds the {MAX_VIDEO_PAYLOAD_SIZE} byte limit."
                        ),
                    ));
                }
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .map_err(|_| {
                        ProviderError::new(
                            PROVIDER_ID,
                            ErrorKind::Unknown,
                            "Gemini returned malformed base64 video.",
                        )
                    })?;
                (decoded, String::new())
            } else if let Some(uri) = video
                .uri
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                self.download_video_uri(uri).await?
            } else {
                return Err(ProviderError::new(
                    PROVIDER_ID,
                    ErrorKind::Unknown,
                    "Gemini returned an empty video block.",
                ));
            };

            if raw.is_empty() || raw.len() > MAX_VIDEO_PAYLOAD_SIZE {
                return Err(ProviderError::new(
                    PROVIDER_ID,
                    ErrorKind::Unknown,
                    format!(
                        "Gemini video size ({} bytes) is outside the allowed range.",
                        raw.len()
                    ),
                ));
            }

            let (ct, ext) = normalize_video_format(video.mime_type.as_deref(), &fetched_ct, &raw);
            if let Some(ref cb) = on_progress {
                cb(VideoProgress {
                    percent: 85,
                    note: "Processing generated video…".to_owned(),
                });
            }

            let interaction_id = inter.id.as_deref().map(str::trim).unwrap_or("").to_owned();
            let duration_ms = (req.duration_sec as i32) * 1000;

            Ok(VideoClip {
                data: raw,
                content_type: ct.to_owned(),
                filename_ext: ext.to_owned(),
                duration_ms,
                model,
                interaction_id,
            })
        })
    }
}

fn infer_video_task(req: &VideoRequest) -> &'static str {
    if req.first_frame.is_some() || req.last_frame.is_some() {
        "image_to_video"
    } else if !req.reference_images.is_empty() {
        "reference_to_video"
    } else {
        "text_to_video"
    }
}

fn build_video_input(req: &VideoRequest, prompt: &str) -> Result<Value, ProviderError> {
    if req.first_frame.is_none() && req.last_frame.is_none() && req.reference_images.is_empty() {
        return Ok(json!(prompt));
    }
    let mut contents = Vec::new();
    if let Some(ref frame) = req.first_frame {
        contents.push(json!({ "type": "text", "text": "First frame:" }));
        contents.push(image_content_from_frame(frame, "first frame")?);
    }
    if let Some(ref frame) = req.last_frame {
        contents.push(json!({ "type": "text", "text": "Last frame:" }));
        contents.push(image_content_from_frame(frame, "last frame")?);
    }
    for (i, frame) in req.reference_images.iter().enumerate() {
        contents.push(json!({ "type": "text", "text": "Reference image:" }));
        contents.push(image_content_from_frame(
            frame,
            &format!("reference image {}", i + 1),
        )?);
    }
    contents.push(json!({ "type": "text", "text": prompt }));
    Ok(Value::Array(contents))
}

fn image_content_from_frame(frame: &VideoFrame, label: &str) -> Result<Value, ProviderError> {
    if frame.data.is_empty() {
        return Err(ProviderError::new(
            PROVIDER_ID,
            ErrorKind::Unknown,
            format!("Video {label} is empty."),
        ));
    }
    let b64 = base64::engine::general_purpose::STANDARD.encode(&frame.data);
    let mt = normalize_image_mime(&frame.content_type, &frame.data);
    Ok(json!({
        "type": "image",
        "data": b64,
        "mime_type": mt,
    }))
}

fn normalize_image_mime(content_type: &str, data: &[u8]) -> &'static str {
    let ct = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let effective = if ct.is_empty() {
        generated_image_type(data).unwrap_or("image/png").to_owned()
    } else {
        ct
    };
    match effective.as_str() {
        "image/png" => "image/png",
        "image/jpeg" | "image/jpg" => "image/jpeg",
        "image/webp" => "image/webp",
        "image/heic" => "image/heic",
        "image/heif" => "image/heif",
        "image/gif" => "image/gif",
        "image/bmp" => "image/bmp",
        "image/tiff" => "image/tiff",
        _ => "image/png",
    }
}

fn extract_video(inter: &InteractionResponse) -> Option<MediaContent> {
    if let Some(ref v) = inter.output_video {
        return Some(MediaContent {
            data: v.data.clone(),
            uri: v.uri.clone(),
            mime_type: v.mime_type.clone(),
        });
    }
    for out in inter.outputs.iter().rev() {
        if out.kind == "video" {
            return Some(MediaContent {
                data: out.data.clone(),
                uri: out.uri.clone(),
                mime_type: out.mime_type.clone(),
            });
        }
    }
    for step in inter.steps.iter().rev() {
        if step.kind != "model_output" {
            continue;
        }
        for c in step.content.iter().rev() {
            if c.kind == "video" {
                return Some(MediaContent {
                    data: c.data.clone(),
                    uri: c.uri.clone(),
                    mime_type: c.mime_type.clone(),
                });
            }
        }
    }
    None
}

fn normalize_video_format(
    mt: Option<&str>,
    resp_ct: &str,
    data: &[u8],
) -> (&'static str, &'static str) {
    let candidates = [mt.unwrap_or(""), resp_ct];
    for raw in candidates {
        let ct = raw
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match ct.as_str() {
            "video/mp4" => return ("video/mp4", ".mp4"),
            "video/webm" => return ("video/webm", ".webm"),
            "video/mov" | "video/quicktime" => return ("video/quicktime", ".mov"),
            "video/mpeg" | "video/mpg" => return ("video/mpeg", ".mpeg"),
            "video/avi" | "video/x-msvideo" => return ("video/avi", ".avi"),
            "video/x-flv" => return ("video/x-flv", ".flv"),
            "video/wmv" | "video/x-ms-wmv" => return ("video/wmv", ".wmv"),
            "video/3gpp" => return ("video/3gpp", ".3gp"),
            _ => {}
        }
    }
    if data.len() >= 12 && &data[4..8] == b"ftyp" {
        return ("video/mp4", ".mp4");
    }
    if data.len() >= 4 && data[0..4] == [0x1a, 0x45, 0xdf, 0xa3] {
        return ("video/webm", ".webm");
    }
    ("video/mp4", ".mp4")
}
