//! Gemini native image generation (Nano Banana Pro / Nano Banana 2) over REST.
//! Ported from `server/internal/media/providers/gemini/image.go`.

use base64::Engine as _;
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::media::errors::{ErrorKind, ProviderError};
use crate::media::provider::{GeneratedImage, ImageGenerator, ImageReference, ImageRequest};
use crate::media::sniff::{REFERENCE_PERSON, REFERENCE_PERSONA, generated_image_type};

use super::{
    GEMINI_API_VERSION, GeminiProvider, MAX_CLIP_PAYLOAD_SIZE, MODEL_GEMINI_3_PRO_IMAGE,
    PROVIDER_ID, truncate_err,
};

pub const DEFAULT_IMAGE_MODEL: &str = MODEL_GEMINI_3_PRO_IMAGE;
pub const DEFAULT_IMAGE_SIZE: &str = "2K";

impl GeminiProvider {
    fn resolve_image_model(&self, req: &ImageRequest) -> String {
        if !req.model.trim().is_empty() {
            return req.model.trim().to_owned();
        }
        let cfg_m = self.cfg.setting(&self.desc, "image_model");
        if !cfg_m.trim().is_empty() {
            return cfg_m.trim().to_owned();
        }
        DEFAULT_IMAGE_MODEL.to_owned()
    }

    fn extract_generated_image(
        &self,
        resp: &GenerateContentResponse,
        model: &str,
    ) -> Result<GeneratedImage, ProviderError> {
        if let Some(ref pf) = resp.prompt_feedback
            && !pf.block_reason.is_empty()
            && pf.block_reason != "BLOCKED_REASON_UNSPECIFIED"
        {
            let detail = self.scrub(pf.block_reason_message.trim());
            let msg = if detail.is_empty() {
                pf.block_reason.to_ascii_lowercase().replace('_', " ")
            } else {
                detail
            };
            return Err(ProviderError::new(
                PROVIDER_ID,
                ErrorKind::Filtered,
                truncate_err(&msg),
            ));
        }

        let mut notes: Vec<String> = Vec::new();
        let mut block_reason = String::new();

        for cand in &resp.candidates {
            if let Some(ref content) = cand.content {
                for part in &content.parts {
                    if part.thought {
                        continue;
                    }
                    if let Some(ref inline) = part.inline_data
                        && !inline.data.is_empty()
                    {
                        let data = base64::engine::general_purpose::STANDARD
                            .decode(inline.data.trim())
                            .map_err(|_| {
                                ProviderError::new(
                                    PROVIDER_ID,
                                    ErrorKind::Unknown,
                                    "Gemini returned malformed base64 image.",
                                )
                            })?;
                        if data.len() > MAX_CLIP_PAYLOAD_SIZE {
                            return Err(ProviderError::new(
                                PROVIDER_ID,
                                ErrorKind::Unknown,
                                format!(
                                    "Generated image exceeds the {} MB limit.",
                                    MAX_CLIP_PAYLOAD_SIZE / (1 << 20)
                                ),
                            ));
                        }
                        let ct = if let Some(sniffed) = generated_image_type(&data) {
                            sniffed.to_owned()
                        } else {
                            let declared = inline.mime_type.trim().to_ascii_lowercase();
                            if declared.starts_with("image/") {
                                declared
                            } else {
                                continue;
                            }
                        };
                        return Ok(GeneratedImage {
                            data,
                            filename_ext: image_ext_for_content_type(&ct).to_owned(),
                            content_type: ct,
                            model: model.to_owned(),
                        });
                    }
                    if !part.text.trim().is_empty() {
                        notes.push(part.text.trim().to_owned());
                    }
                }
            }
            if is_image_safety_finish(&cand.finish_reason) {
                let msg = self.scrub(cand.finish_message.trim());
                block_reason = if !msg.is_empty() {
                    msg
                } else {
                    cand.finish_reason.to_ascii_lowercase().replace('_', " ")
                };
            }
        }

        if !block_reason.is_empty() {
            return Err(ProviderError::new(
                PROVIDER_ID,
                ErrorKind::Filtered,
                truncate_err(&block_reason),
            ));
        }
        if !notes.is_empty() {
            let note = self.scrub(&notes.join(" "));
            let lower = note.to_ascii_lowercase();
            let kind = if lower.contains("safety")
                || lower.contains("policy")
                || lower.contains("cannot")
                || lower.contains("can't")
                || lower.contains("unable to")
                || lower.contains("inappropriate")
            {
                ErrorKind::Filtered
            } else {
                ErrorKind::Unknown
            };
            return Err(ProviderError::new(PROVIDER_ID, kind, truncate_err(&note)));
        }
        Err(ProviderError::new(
            PROVIDER_ID,
            ErrorKind::Unknown,
            "Gemini returned no image for this prompt.",
        ))
    }
}

impl ImageGenerator for GeminiProvider {
    fn generate_image<'a>(
        &'a self,
        req: ImageRequest,
    ) -> BoxFuture<'a, Result<GeneratedImage, ProviderError>> {
        Box::pin(async move {
            let prompt = req.prompt.trim();
            if prompt.is_empty() {
                return Err(ProviderError::new(
                    PROVIDER_ID,
                    ErrorKind::Unknown,
                    "An image prompt is required.",
                ));
            }
            let base = self.base_url()?;
            let model = self.resolve_image_model(&req);
            let image_size = if !req.image_size.trim().is_empty() {
                req.image_size.trim().to_owned()
            } else {
                self.cfg.setting(&self.desc, "image_size").trim().to_owned()
            };

            let parts = build_image_parts(prompt, &req.references);
            let mut gen_cfg = serde_json::Map::new();
            gen_cfg.insert("responseModalities".to_owned(), json!(["TEXT", "IMAGE"]));

            let aspect = req.aspect_ratio.trim();
            if !aspect.is_empty() || !image_size.is_empty() {
                let mut img_cfg = serde_json::Map::new();
                if !aspect.is_empty() {
                    img_cfg.insert("aspectRatio".to_owned(), json!(aspect));
                }
                if !image_size.is_empty() {
                    img_cfg.insert("imageSize".to_owned(), json!(image_size));
                }
                gen_cfg.insert("imageConfig".to_owned(), Value::Object(img_cfg));
            }

            let body = json!({
                "contents": [{ "role": "user", "parts": parts }],
                "generationConfig": Value::Object(gen_cfg),
            });

            let url = format!("{base}/{GEMINI_API_VERSION}/models/{model}:generateContent");
            let val = self.send_json(self.http.post(&url).json(&body)).await?;
            let parsed: GenerateContentResponse = serde_json::from_value(val).map_err(|e| {
                ProviderError::new(
                    PROVIDER_ID,
                    ErrorKind::Unknown,
                    format!("Gemini returned unreadable image response: {e}"),
                )
            })?;
            self.extract_generated_image(&parsed, &model)
        })
    }
}

fn build_image_parts(prompt: &str, refs: &[ImageReference]) -> Vec<Value> {
    let mut parts = Vec::with_capacity(refs.len() * 2 + 1);
    for r in refs {
        if r.data.is_empty() {
            continue;
        }
        let ct = if r.content_type.trim().is_empty() {
            "image/png"
        } else {
            r.content_type.trim()
        };
        match r.role.as_str() {
            REFERENCE_PERSONA => {
                parts.push(json!({
                    "text": "Reference image of the chat's persona. Keep this likeness (face, hair, build, distinguishing features) wherever the image shows them:"
                }));
            }
            REFERENCE_PERSON => {
                parts.push(json!({
                    "text": "Reference image of the person the chat is with. Keep this likeness (face, hair, build, distinguishing features) wherever the image shows them:"
                }));
            }
            _ => {}
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(&r.data);
        parts.push(json!({
            "inlineData": {
                "mimeType": ct,
                "data": b64,
            }
        }));
    }
    parts.push(json!({ "text": prompt }));
    parts
}

fn is_image_safety_finish(r: &str) -> bool {
    matches!(
        r,
        "SAFETY"
            | "PROHIBITED_CONTENT"
            | "RECITATION"
            | "BLOCKLIST"
            | "SPII"
            | "IMAGE_SAFETY"
            | "IMAGE_PROHIBITED_CONTENT"
            | "IMAGE_RECITATION"
    )
}

fn image_ext_for_content_type(ct: &str) -> &'static str {
    match ct.trim().to_ascii_lowercase().as_str() {
        "image/jpeg" => ".jpg",
        "image/webp" => ".webp",
        "image/gif" => ".gif",
        _ => ".png",
    }
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct GenerateContentResponse {
    #[serde(default)]
    pub(crate) candidates: Vec<Candidate>,
    #[serde(default, alias = "promptFeedback")]
    pub(crate) prompt_feedback: Option<PromptFeedback>,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct PromptFeedback {
    #[serde(default, alias = "blockReason")]
    pub(crate) block_reason: String,
    #[serde(default, alias = "blockReasonMessage")]
    pub(crate) block_reason_message: String,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct Candidate {
    #[serde(default)]
    pub(crate) content: Option<Content>,
    #[serde(default, alias = "finishReason")]
    pub(crate) finish_reason: String,
    #[serde(default, alias = "finishMessage")]
    pub(crate) finish_message: String,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct Content {
    #[serde(default)]
    pub(crate) parts: Vec<Part>,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct Part {
    #[serde(default)]
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) thought: bool,
    #[serde(default, alias = "inlineData")]
    pub(crate) inline_data: Option<InlineData>,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct InlineData {
    #[serde(default, alias = "mimeType")]
    pub(crate) mime_type: String,
    #[serde(default)]
    pub(crate) data: String,
}
