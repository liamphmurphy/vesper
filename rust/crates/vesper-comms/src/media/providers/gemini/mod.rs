//! Google Gemini media provider adapter (Nano Banana images, Lyria 3 music,
//! Gemini Omni video, and Gemini TTS persona voices) over REST/SSE via `reqwest`.
//! Ported from `server/internal/media/providers/gemini/gemini.go`.

pub mod image;
pub mod quota;
pub mod speech;
pub mod video;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use chrono::Utc;
use futures_util::future::BoxFuture;
use reqwest::{Client, Response};
use serde::Deserialize;
use serde_json::Value;
use url::Url;

use crate::media::descriptor::{Descriptor, FieldOption, FieldSpec, ResolvedConfig};
use crate::media::errors::{ErrorKind, ProviderError};
use crate::media::provider::{
    AudioClip, Capability, ImageGenerator, MusicGenerator, MusicLength, MusicProgress,
    MusicProgressFn, MusicRequest, Provider, SpeechGenerator, StreamingSpeechGenerator,
    VideoGenerator,
};
use crate::media::registry::{Entry, Registry};
use crate::media::sniff::{MAX_CHAT_ATTACHMENT_BYTES, audio_type_from_head};

use self::image::{DEFAULT_IMAGE_MODEL, DEFAULT_IMAGE_SIZE};
use self::quota::{parse_quota_details, until_daily_reset};
use self::speech::{DEFAULT_SPEECH_MODEL, LITE_SPEECH_MODEL};
use self::video::DEFAULT_VIDEO_MODEL;

pub const PROVIDER_ID: &str = "gemini";
pub const DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com";
pub const GEMINI_API_VERSION: &str = "v1beta";
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(2);
pub const DEFAULT_VERTEX_LOC: &str = "us-central1";
pub const MODEL_AUTO: &str = "auto";
pub const BACKEND_GEMINI_API: &str = "gemini_api";
pub const BACKEND_VERTEX_AI: &str = "vertex_ai";

pub const MODEL_GEMINI_3_PRO_IMAGE: &str = "gemini-3-pro-image";
pub const MODEL_GEMINI_31_FLASH_IMAGE: &str = "gemini-3.1-flash-image";
pub const MODEL_GEMINI_NANO_BANANA_21: &str = "gemini-nano-banana-2.1";
pub const MODEL_GEMINI_31_FLASH_LITE_IMAGE: &str = "gemini-3.1-flash-lite-image";
pub const MODEL_GEMINI_25_FLASH_IMAGE: &str = "gemini-2.5-flash-image";
pub const MODEL_LYRIA_3_CLIP_PREVIEW: &str = "lyria-3-clip-preview";
pub const MODEL_LYRIA_3_PRO_PREVIEW: &str = "lyria-3-pro-preview";
pub const MODEL_LYRIA_35: &str = "lyria-3.5";
pub const MODEL_GEMINI_OMNI_12_FLASH: &str = "gemini-omni-1.2-flash";
pub const MODEL_GEMINI_OMNI_11_FLASH: &str = "gemini-omni-1.1-flash";
pub const MODEL_GEMINI_OMNI_FLASH_PREVIEW: &str = "gemini-omni-flash-preview";

pub(crate) const MAX_CLIP_PAYLOAD_SIZE: usize = MAX_CHAT_ATTACHMENT_BYTES;

/// Transport and polling overrides (primarily for tests).
#[derive(Debug, Clone)]
pub struct Options {
    pub base_url: Option<String>,
    pub http_client: Option<Client>,
    pub poll_interval: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            base_url: None,
            http_client: None,
            poll_interval: DEFAULT_POLL_INTERVAL,
        }
    }
}

/// Returns Gemini's provider metadata and Settings field schema.
pub fn descriptor() -> Descriptor {
    Descriptor {
        id: PROVIDER_ID.to_owned(),
        label: "Gemini (Nano Banana, Lyria, Omni & TTS)".to_owned(),
        description: "Nano Banana images, Lyria 3 music, Gemini Omni video and Gemini TTS persona voices via Google AI Studio API key or GCP Vertex AI.".to_owned(),
        capabilities: vec![
            Capability::Image,
            Capability::Music,
            Capability::Video,
            Capability::Tts,
        ],
        coming_soon: false,
        fields: vec![
            FieldSpec {
                key: "backend".to_owned(),
                label: "Backend".to_owned(),
                kind: "segmented".to_owned(),
                default: BACKEND_GEMINI_API.to_owned(),
                help: "Use AI Studio API key (applies GCP credits) or Vertex AI billing".to_owned(),
                options: vec![
                    FieldOption::new(BACKEND_GEMINI_API, "Gemini API"),
                    FieldOption::new(BACKEND_VERTEX_AI, "Vertex AI"),
                ],
                ..Default::default()
            },
            FieldSpec {
                key: "api_key".to_owned(),
                label: "API Key".to_owned(),
                kind: "secret".to_owned(),
                required: true,
                placeholder: "AIza...".to_owned(),
                show_when: HashMap::from([("backend".to_owned(), BACKEND_GEMINI_API.to_owned())]),
                ..Default::default()
            },
            FieldSpec {
                key: "project".to_owned(),
                label: "GCP Project ID".to_owned(),
                kind: "text".to_owned(),
                required: true,
                placeholder: "my-gcp-project".to_owned(),
                show_when: HashMap::from([("backend".to_owned(), BACKEND_VERTEX_AI.to_owned())]),
                ..Default::default()
            },
            FieldSpec {
                key: "location".to_owned(),
                label: "GCP Location".to_owned(),
                kind: "text".to_owned(),
                required: true,
                default: DEFAULT_VERTEX_LOC.to_owned(),
                placeholder: DEFAULT_VERTEX_LOC.to_owned(),
                show_when: HashMap::from([("backend".to_owned(), BACKEND_VERTEX_AI.to_owned())]),
                ..Default::default()
            },
            FieldSpec {
                key: "image_model".to_owned(),
                label: "Image Model".to_owned(),
                kind: "select".to_owned(),
                default: DEFAULT_IMAGE_MODEL.to_owned(),
                help: "Used when Image engine is set to Gemini API (or Auto fallback)".to_owned(),
                options: vec![
                    FieldOption::new(
                        MODEL_GEMINI_3_PRO_IMAGE,
                        "Gemini 3 Pro Image (Nano Banana Pro — highest quality)",
                    ),
                    FieldOption::new(
                        MODEL_GEMINI_31_FLASH_IMAGE,
                        "Gemini 3.1 Flash Image (Nano Banana 2 — fast & sharp)",
                    ),
                    FieldOption::new(
                        MODEL_GEMINI_NANO_BANANA_21,
                        "Nano Banana 2.1 (Fast editing & consistency)",
                    ),
                    FieldOption::new(
                        MODEL_GEMINI_31_FLASH_LITE_IMAGE,
                        "Gemini 3.1 Flash-Lite Image (Fastest)",
                    ),
                    FieldOption::new(MODEL_GEMINI_25_FLASH_IMAGE, "Gemini 2.5 Flash Image"),
                ],
                ..Default::default()
            },
            FieldSpec {
                key: "image_size".to_owned(),
                label: "Image Resolution".to_owned(),
                kind: "segmented".to_owned(),
                default: DEFAULT_IMAGE_SIZE.to_owned(),
                options: vec![
                    FieldOption::new("1K", "1K"),
                    FieldOption::new("2K", "2K"),
                    FieldOption::new("4K", "4K"),
                ],
                ..Default::default()
            },
            FieldSpec {
                key: "model".to_owned(),
                label: "Music Model".to_owned(),
                kind: "select".to_owned(),
                default: MODEL_AUTO.to_owned(),
                options: vec![
                    FieldOption::new(
                        MODEL_AUTO,
                        "Lyria 3 (Auto: Clip for 30s, Pro for full track)",
                    ),
                    FieldOption::new(MODEL_LYRIA_3_CLIP_PREVIEW, "Lyria 3 Clip (30s preview)"),
                    FieldOption::new(MODEL_LYRIA_3_PRO_PREVIEW, "Lyria 3 Pro (Full track)"),
                    FieldOption::new(MODEL_LYRIA_35, "Lyria 3.5 (Flagship full track)"),
                ],
                ..Default::default()
            },
            FieldSpec {
                key: "video_model".to_owned(),
                label: "Video Model".to_owned(),
                kind: "select".to_owned(),
                default: DEFAULT_VIDEO_MODEL.to_owned(),
                options: vec![
                    FieldOption::new(MODEL_GEMINI_OMNI_12_FLASH, "Gemini Omni 1.2 Flash"),
                    FieldOption::new(MODEL_GEMINI_OMNI_11_FLASH, "Gemini Omni 1.1 Flash"),
                    FieldOption::new(
                        MODEL_GEMINI_OMNI_FLASH_PREVIEW,
                        "Gemini Omni Flash (Preview)",
                    ),
                ],
                ..Default::default()
            },
            FieldSpec {
                key: "tts_model".to_owned(),
                label: "Voice Model".to_owned(),
                kind: "select".to_owned(),
                default: DEFAULT_SPEECH_MODEL.to_owned(),
                help: "Persona voices: Flash sounds best; Flash-Lite costs about a third less"
                    .to_owned(),
                options: vec![
                    FieldOption::new(DEFAULT_SPEECH_MODEL, "Gemini 3.8 Flash TTS"),
                    FieldOption::new(LITE_SPEECH_MODEL, "Gemini 3.8 Flash-Lite TTS"),
                ],
                ..Default::default()
            },
        ],
    }
}

/// Registers the Gemini provider on `reg`.
pub fn register(reg: &Registry, opts: Options) {
    let desc = descriptor();
    let desc_avail = desc.clone();
    reg.register(Entry {
        descriptor: desc,
        check_availability: Some(Arc::new(move |cfg| {
            if cfg.setting(&desc_avail, "backend") == BACKEND_VERTEX_AI {
                if cfg
                    .settings
                    .get("project")
                    .is_none_or(|s| s.trim().is_empty())
                {
                    return (
                        false,
                        "Set a GCP Project ID in Settings → Workspace → Media providers."
                            .to_owned(),
                    );
                }
                if cfg.setting(&desc_avail, "location").trim().is_empty() {
                    return (
                        false,
                        "Set a GCP Location in Settings → Workspace → Media providers.".to_owned(),
                    );
                }
                (true, String::new())
            } else if cfg
                .secrets
                .get("api_key")
                .is_none_or(|s| s.trim().is_empty())
            {
                (
                    false,
                    "Add a Gemini API key in Settings → Workspace → Media providers.".to_owned(),
                )
            } else {
                (true, String::new())
            }
        })),
        new_provider: Some(Arc::new(move |cfg| {
            Ok(Arc::new(GeminiProvider::new(cfg.clone(), opts.clone())))
        })),
    });
}

/// Gemini media provider backed by REST/SSE HTTP calls via `reqwest`.
#[derive(Debug, Clone)]
pub struct GeminiProvider {
    pub(crate) desc: Descriptor,
    pub(crate) cfg: ResolvedConfig,
    pub(crate) opts: Options,
    pub(crate) api_key: String,
    pub(crate) http: Client,
}

impl GeminiProvider {
    pub fn new(cfg: ResolvedConfig, opts: Options) -> Self {
        let api_key = cfg
            .secrets
            .get("api_key")
            .map(|s| s.trim().to_owned())
            .unwrap_or_default();
        let http = opts.http_client.clone().unwrap_or_default();
        Self {
            desc: descriptor(),
            cfg,
            opts,
            api_key,
            http,
        }
    }

    pub(crate) fn base_url(&self) -> Result<String, ProviderError> {
        let backend = self.cfg.setting(&self.desc, "backend");
        if backend == BACKEND_VERTEX_AI {
            let project = self
                .cfg
                .settings
                .get("project")
                .map(|s| s.trim())
                .unwrap_or("");
            let location = self.cfg.setting(&self.desc, "location");
            let location = location.trim();
            if project.is_empty() || location.is_empty() {
                return Err(ProviderError::new(
                    PROVIDER_ID,
                    ErrorKind::Unavailable,
                    "Vertex AI backend requires a GCP Project ID and Location.",
                ));
            }
            if let Some(ref custom) = self.opts.base_url
                && !custom.trim().is_empty()
            {
                return Ok(custom.trim().trim_end_matches('/').to_owned());
            }
            return Ok(format!("https://{location}-aiplatform.googleapis.com"));
        }
        if self.api_key.is_empty() {
            return Err(ProviderError::new(
                PROVIDER_ID,
                ErrorKind::Unavailable,
                "Gemini API key is not configured.",
            ));
        }
        let base = self
            .opts
            .base_url
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_BASE_URL);
        Ok(base.trim().trim_end_matches('/').to_owned())
    }

    pub(crate) fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if !self.api_key.is_empty() {
            req.header("x-goog-api-key", &self.api_key)
        } else {
            req
        }
    }

    pub(crate) async fn send_json(
        &self,
        req: reqwest::RequestBuilder,
    ) -> Result<Value, ProviderError> {
        let resp = self
            .apply_auth(req)
            .send()
            .await
            .map_err(|e| self.map_transport_error(e))?;
        self.parse_json_response(resp).await
    }

    pub(crate) async fn parse_json_response(&self, resp: Response) -> Result<Value, ProviderError> {
        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(parse_retry_after)
            .unwrap_or(Duration::ZERO);
        let body = resp.text().await.map_err(|e| self.map_transport_error(e))?;
        if !(200..300).contains(&status) {
            return Err(self.map_http_error(status, retry_after, &body));
        }
        serde_json::from_str(&body).map_err(|e| {
            ProviderError::new(
                PROVIDER_ID,
                ErrorKind::Unknown,
                format!("Gemini returned unreadable JSON: {e}"),
            )
        })
    }

    pub(crate) fn map_transport_error(&self, err: reqwest::Error) -> ProviderError {
        let cleaned = self.scrub(&err.to_string());
        ProviderError {
            provider: PROVIDER_ID.to_owned(),
            kind: ErrorKind::Unavailable,
            http_status: 0,
            retry_after: Duration::ZERO,
            message: truncate_err(&cleaned),
            detail: Some(truncate_err(&cleaned)),
        }
    }

    pub(crate) fn map_http_error(
        &self,
        status: u16,
        mut retry_after: Duration,
        body: &str,
    ) -> ProviderError {
        let mut api_status = String::new();
        let mut raw_msg = body.to_owned();
        let mut details: Vec<Value> = Vec::new();

        if let Ok(v) = serde_json::from_str::<Value>(body) {
            let err_obj = v.get("error").unwrap_or(&v);
            if let Some(msg) = err_obj.get("message").and_then(Value::as_str) {
                raw_msg = msg.to_owned();
            }
            if let Some(st) = err_obj.get("status").and_then(Value::as_str) {
                api_status = st.to_owned();
            } else if let Some(code) = err_obj.get("code").and_then(Value::as_str) {
                api_status = code.to_owned();
            }
            if let Some(arr) = err_obj.get("details").and_then(Value::as_array) {
                details = arr.clone();
            }
        }

        let cleaned = self.scrub(raw_msg.trim());
        let lower = format!("{} {}", cleaned, api_status).to_ascii_lowercase();

        let mut kind = ErrorKind::Unknown;
        let mut friendly = cleaned.clone();

        if status == 401
            || status == 403
            || lower.contains("unauthenticated")
            || lower.contains("permission_denied")
            || lower.contains("api_key_invalid")
            || lower.contains("api key not valid")
        {
            kind = ErrorKind::Auth;
            friendly = "Gemini rejected this API key or billing is disabled. Verify your key and GCP billing link in Settings → Workspace → Media providers.".to_owned();
            if !cleaned.is_empty() && !lower.contains("api key not valid") {
                friendly.push_str(&format!(" ({})", truncate_err(&cleaned)));
            }
        } else if status == 429 || lower.contains("resource_exhausted") || lower.contains("quota") {
            kind = ErrorKind::Quota;
            friendly = "Gemini quota or monthly credit limit reached (429). Check your GCP credit budget or try again shortly.".to_owned();
            let q = parse_quota_details(&details);
            if q.daily {
                friendly = q.message();
                retry_after = until_daily_reset(Utc::now());
            } else if q.per_minute {
                kind = ErrorKind::RateLimit;
                friendly = q.message();
                retry_after = retry_after.max(q.retry_delay);
            }
        } else if lower.contains("safety")
            || lower.contains("prohibited")
            || lower.contains("content filter")
            || lower.contains("blocked")
        {
            kind = ErrorKind::Filtered;
            friendly = "Gemini blocked this prompt under content safety rules. Edit the prompt or lyrics and try again.".to_owned();
        } else if status >= 500 || status == 408 {
            kind = ErrorKind::Unavailable;
            friendly = format!("Gemini service returned HTTP {status}. Try again in a moment.");
        } else if friendly.is_empty() {
            friendly = "Gemini request failed.".to_owned();
        } else {
            friendly = truncate_err(&friendly);
        }

        ProviderError {
            provider: PROVIDER_ID.to_owned(),
            kind,
            http_status: status,
            retry_after,
            message: friendly,
            detail: Some(truncate_err(&cleaned)),
        }
    }

    pub(crate) fn interaction_error_for(
        &self,
        inter: &InteractionResponse,
        media_kind: &str,
    ) -> ProviderError {
        let mut parts = Vec::new();
        for e in &inter.errors {
            if let Some(m) = &e.message
                && !m.trim().is_empty()
            {
                parts.push(m.trim().to_owned());
            } else if let Some(c) = &e.code
                && !c.trim().is_empty()
            {
                parts.push(c.trim().to_owned());
            }
        }
        let detail = self.scrub(&parts.join("; "));
        let lower = detail.to_ascii_lowercase();
        let kind = if inter.status == "budget_exceeded"
            || lower.contains("quota")
            || lower.contains("resource_exhausted")
            || lower.contains("budget")
        {
            ErrorKind::Quota
        } else if lower.contains("safety")
            || lower.contains("prohibited")
            || lower.contains("blocked")
            || lower.contains("policy")
        {
            ErrorKind::Filtered
        } else if lower.contains("permission")
            || lower.contains("unauthenticated")
            || lower.contains("unauthorized")
        {
            ErrorKind::Auth
        } else {
            ErrorKind::Unknown
        };
        let msg = if detail.is_empty() {
            format!(
                "Gemini {media_kind} generation ended with status {}.",
                inter.status
            )
        } else {
            detail
        };
        ProviderError::new(PROVIDER_ID, kind, msg)
    }

    pub(crate) fn scrub(&self, s: &str) -> String {
        if self.api_key.is_empty() || s.is_empty() {
            return s.to_owned();
        }
        let escaped: String =
            url::form_urlencoded::byte_serialize(self.api_key.as_bytes()).collect();
        s.replace(&self.api_key, "[REDACTED]")
            .replace(&escaped, "[REDACTED]")
    }

    fn resolve_music_model(&self, req: &MusicRequest) -> String {
        let m = req.model.trim();
        if !m.is_empty() && m != MODEL_AUTO {
            return m.to_owned();
        }
        let cfg_m = self.cfg.setting(&self.desc, "model");
        let cfg_m = cfg_m.trim();
        if !cfg_m.is_empty() && cfg_m != MODEL_AUTO {
            return cfg_m.to_owned();
        }
        if req.length == MusicLength::Full {
            MODEL_LYRIA_3_PRO_PREVIEW.to_owned()
        } else {
            MODEL_LYRIA_3_CLIP_PREVIEW.to_owned()
        }
    }

    pub(crate) async fn create_interaction(
        &self,
        body: &Value,
    ) -> Result<InteractionResponse, ProviderError> {
        let base = self.base_url()?;
        let url = format!("{base}/{GEMINI_API_VERSION}/interactions");
        let val = self.send_json(self.http.post(&url).json(body)).await?;
        serde_json::from_value(val).map_err(|e| {
            ProviderError::new(
                PROVIDER_ID,
                ErrorKind::Unknown,
                format!("Gemini returned unreadable interaction response: {e}"),
            )
        })
    }

    pub(crate) async fn get_interaction(
        &self,
        id: &str,
    ) -> Result<InteractionResponse, ProviderError> {
        let base = self.base_url()?;
        let url = format!("{base}/{GEMINI_API_VERSION}/interactions/{id}");
        let val = self.send_json(self.http.get(&url)).await?;
        serde_json::from_value(val).map_err(|e| {
            ProviderError::new(
                PROVIDER_ID,
                ErrorKind::Unknown,
                format!("Gemini returned unreadable interaction poll response: {e}"),
            )
        })
    }

    pub(crate) fn should_attach_api_key(&self, target: &Url) -> bool {
        let Some(host) = target.host_str() else {
            return false;
        };
        let host_lower = host.to_ascii_lowercase();
        if host_lower == "generativelanguage.googleapis.com"
            || host_lower.ends_with(".googleapis.com")
        {
            return true;
        }
        if let Some(ref base) = self.opts.base_url
            && let Ok(parsed_base) = Url::parse(base)
            && let (Some(bh), Some(th)) = (parsed_base.host_str(), target.host_str())
            && bh.eq_ignore_ascii_case(th)
            && parsed_base.port_or_known_default() == target.port_or_known_default()
        {
            return true;
        }
        false
    }
}

impl Provider for GeminiProvider {
    fn id(&self) -> &str {
        PROVIDER_ID
    }
    fn label(&self) -> &str {
        &self.desc.label
    }
    fn check(&self) -> BoxFuture<'_, Result<(), ProviderError>> {
        Box::pin(async move {
            let base = self.base_url()?;
            let url = format!("{base}/{GEMINI_API_VERSION}/models?pageSize=1");
            let _ = self.send_json(self.http.get(&url)).await?;
            Ok(())
        })
    }
    fn as_music(self: Arc<Self>) -> Option<Arc<dyn MusicGenerator>> {
        Some(self)
    }
    fn as_video(self: Arc<Self>) -> Option<Arc<dyn VideoGenerator>> {
        Some(self)
    }
    fn as_speech(self: Arc<Self>) -> Option<Arc<dyn SpeechGenerator>> {
        Some(self)
    }
    fn as_streaming_speech(self: Arc<Self>) -> Option<Arc<dyn StreamingSpeechGenerator>> {
        Some(self)
    }
    fn as_image(self: Arc<Self>) -> Option<Arc<dyn ImageGenerator>> {
        Some(self)
    }
}

impl MusicGenerator for GeminiProvider {
    fn generate_music<'a>(
        &'a self,
        req: MusicRequest,
        on_progress: Option<MusicProgressFn>,
    ) -> BoxFuture<'a, Result<AudioClip, ProviderError>> {
        Box::pin(async move {
            if req.prompt.trim().is_empty() {
                return Err(ProviderError::new(
                    PROVIDER_ID,
                    ErrorKind::Unknown,
                    "A music prompt is required.",
                ));
            }
            let model = self.resolve_music_model(&req);
            let prompt = format_music_prompt(&req);
            if let Some(ref cb) = on_progress {
                cb(MusicProgress {
                    percent: 20,
                    note: "Sending request to Gemini · Lyria…".to_owned(),
                });
            }

            let body = serde_json::json!({
                "model": model,
                "input": prompt,
            });
            let mut inter = self.create_interaction(&body).await?;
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
                    cb(MusicProgress {
                        percent: progress_pct,
                        note: "Generating with Gemini · Lyria…".to_owned(),
                    });
                }
                tokio::time::sleep(self.opts.poll_interval).await;
                inter = self.get_interaction(&id).await?;
            }

            if !inter.status.is_empty() && inter.status != "completed" {
                return Err(self.interaction_error_for(&inter, "music"));
            }

            let Some(audio) = extract_audio(&inter) else {
                if !inter.errors.is_empty() {
                    return Err(self.interaction_error_for(&inter, "music"));
                }
                return Err(ProviderError::new(
                    PROVIDER_ID,
                    ErrorKind::Unknown,
                    "Gemini completed without returning any audio data.",
                ));
            };

            let encoded = audio
                .data
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let Some(encoded) = encoded else {
                if audio.uri.as_deref().is_some_and(|u| !u.is_empty()) {
                    return Err(ProviderError::new(
                        PROVIDER_ID,
                        ErrorKind::Unknown,
                        "Gemini returned an external audio URI without inline audio bytes.",
                    ));
                }
                return Err(ProviderError::new(
                    PROVIDER_ID,
                    ErrorKind::Unknown,
                    "Gemini returned an empty audio block.",
                ));
            };

            let raw = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|_| {
                    ProviderError::new(
                        PROVIDER_ID,
                        ErrorKind::Unknown,
                        "Gemini returned malformed base64 audio.",
                    )
                })?;
            if raw.is_empty() || raw.len() > MAX_CLIP_PAYLOAD_SIZE {
                return Err(ProviderError::new(
                    PROVIDER_ID,
                    ErrorKind::Unknown,
                    format!(
                        "Gemini audio size ({} bytes) is outside the allowed range.",
                        raw.len()
                    ),
                ));
            }

            let (ct, ext) = normalize_audio_format(audio.mime_type.as_deref(), &raw);
            if let Some(ref cb) = on_progress {
                cb(MusicProgress {
                    percent: 85,
                    note: "Processing generated track…".to_owned(),
                });
            }
            let lyrics = inter
                .output_text
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .to_owned();

            Ok(AudioClip {
                data: raw,
                content_type: ct.to_owned(),
                filename_ext: ext.to_owned(),
                duration_ms: 0,
                generated_lyrics: lyrics,
                model,
            })
        })
    }
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct InteractionResponse {
    #[serde(default)]
    pub(crate) id: Option<String>,
    #[serde(default)]
    pub(crate) status: String,
    #[serde(default, alias = "outputText", alias = "output_text")]
    pub(crate) output_text: Option<String>,
    #[serde(default, alias = "outputAudio", alias = "output_audio")]
    pub(crate) output_audio: Option<MediaContent>,
    #[serde(default, alias = "outputVideo", alias = "output_video")]
    pub(crate) output_video: Option<MediaContent>,
    #[serde(default)]
    pub(crate) outputs: Vec<OutputItem>,
    #[serde(default)]
    pub(crate) steps: Vec<InteractionStep>,
    #[serde(default)]
    pub(crate) errors: Vec<InteractionErrorItem>,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct MediaContent {
    #[serde(default)]
    pub(crate) data: Option<String>,
    #[serde(default)]
    pub(crate) uri: Option<String>,
    #[serde(default, alias = "mimeType", alias = "mime_type")]
    pub(crate) mime_type: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct OutputItem {
    #[serde(default, rename = "type")]
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) data: Option<String>,
    #[serde(default)]
    pub(crate) uri: Option<String>,
    #[serde(default, alias = "mimeType", alias = "mime_type")]
    pub(crate) mime_type: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct InteractionStep {
    #[serde(default, rename = "type")]
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) content: Vec<OutputItem>,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct InteractionErrorItem {
    #[serde(default)]
    pub(crate) code: Option<String>,
    #[serde(default)]
    pub(crate) message: Option<String>,
}

fn format_music_prompt(req: &MusicRequest) -> String {
    let prompt = req.prompt.trim();
    if req.instrumental {
        return format!("{prompt}\n\nInstrumental only. No vocals or lyrics.");
    }
    let lyrics = req.lyrics.trim();
    if !lyrics.is_empty() {
        return format!("{prompt}\n\nLyrics:\n{lyrics}");
    }
    prompt.to_owned()
}

fn extract_audio(inter: &InteractionResponse) -> Option<MediaContent> {
    if let Some(ref a) = inter.output_audio {
        return Some(MediaContent {
            data: a.data.clone(),
            uri: a.uri.clone(),
            mime_type: a.mime_type.clone(),
        });
    }
    for out in inter.outputs.iter().rev() {
        if out.kind == "audio" {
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
            if c.kind == "audio" {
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

fn normalize_audio_format(mt: Option<&str>, data: &[u8]) -> (&'static str, &'static str) {
    if let Some(mt) = mt {
        match mt.trim().to_ascii_lowercase().as_str() {
            "audio/mp3" | "audio/mpeg" => return ("audio/mpeg", ".mp3"),
            "audio/wav" | "audio/x-wav" | "audio/l16" => return ("audio/wav", ".wav"),
            "audio/ogg" => return ("audio/ogg", ".ogg"),
            "audio/m4a" | "audio/mp4" | "audio/aac" => return ("audio/mp4", ".m4a"),
            _ => {}
        }
    }
    match audio_type_from_head(data) {
        "audio/wav" => ("audio/wav", ".wav"),
        "audio/ogg" => ("audio/ogg", ".ogg"),
        "audio/mp4" => ("audio/mp4", ".m4a"),
        _ => ("audio/mpeg", ".mp3"),
    }
}

pub(crate) fn parse_retry_after(val: &str) -> Duration {
    let val = val.trim();
    if let Ok(secs) = val.parse::<u64>()
        && secs > 0
    {
        return Duration::from_secs(secs);
    }
    Duration::ZERO
}

pub(crate) fn truncate_err(s: &str) -> String {
    let collapsed: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.len() > 240 {
        let mut end = 240;
        while end > 0 && !collapsed.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}…", &collapsed[..end])
    } else {
        collapsed
    }
}
