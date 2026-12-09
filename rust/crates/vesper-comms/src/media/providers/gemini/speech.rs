//! Gemini TTS speech generation (blocking REST + streaming SSE).
//! Ported from `server/internal/media/providers/gemini/speech.go`.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use crate::media::errors::{ErrorKind, ProviderError};
use crate::media::provider::{
    SpeechChunk, SpeechChunkFn, SpeechClip, SpeechGenerator, SpeechRequest,
    StreamingSpeechGenerator, Voice,
};
use crate::speech::wav::{DEFAULT_PCM_RATE, wav_data, wav_from_pcm};

use super::image::GenerateContentResponse;
use super::{GEMINI_API_VERSION, GeminiProvider, PROVIDER_ID, parse_retry_after};

pub const DEFAULT_SPEECH_MODEL: &str = "gemini-3.8-flash-tts";
pub const LITE_SPEECH_MODEL: &str = "gemini-3.8-flash-lite-tts";
pub const DEFAULT_VOICE: &str = "Kore";
const MAX_SPEECH_CHARS: usize = 4000;

const VOICES: &[(&str, &str)] = &[
    ("Zephyr", "Bright"),
    ("Puck", "Upbeat"),
    ("Charon", "Informative"),
    ("Kore", "Firm"),
    ("Fenrir", "Excitable"),
    ("Leda", "Youthful"),
    ("Orus", "Firm"),
    ("Aoede", "Breezy"),
    ("Callirrhoe", "Easy-going"),
    ("Autonoe", "Bright"),
    ("Enceladus", "Breathy"),
    ("Iapetus", "Clear"),
    ("Umbriel", "Easy-going"),
    ("Algieba", "Smooth"),
    ("Despina", "Smooth"),
    ("Erinome", "Clear"),
    ("Algenib", "Gravelly"),
    ("Rasalgethi", "Informative"),
    ("Laomedeia", "Upbeat"),
    ("Achernar", "Soft"),
    ("Alnilam", "Firm"),
    ("Schedar", "Even"),
    ("Gacrux", "Mature"),
    ("Pulcherrima", "Forward"),
    ("Achird", "Friendly"),
    ("Zubenelgenubi", "Casual"),
    ("Vindemiatrix", "Gentle"),
    ("Sadachbia", "Lively"),
    ("Sadaltager", "Knowledgeable"),
    ("Sulafat", "Warm"),
];

impl GeminiProvider {
    fn prepare_speech(&self, req: &SpeechRequest) -> Result<(String, Value), ProviderError> {
        let text = req.text.trim();
        if text.is_empty() || text.len() > MAX_SPEECH_CHARS {
            return Err(ProviderError::new(
                PROVIDER_ID,
                ErrorKind::Unknown,
                format!("Speech text must be 1–{MAX_SPEECH_CHARS} characters."),
            ));
        }
        let voice = if req.voice.trim().is_empty() {
            DEFAULT_VOICE
        } else {
            req.voice.trim()
        };
        let model = if !req.model.trim().is_empty() {
            req.model.trim().to_owned()
        } else {
            let cfg_m = self.cfg.setting(&self.desc, "tts_model");
            if !cfg_m.trim().is_empty() {
                cfg_m.trim().to_owned()
            } else {
                DEFAULT_SPEECH_MODEL.to_owned()
            }
        };

        let mut part = serde_json::Map::new();
        part.insert("text".to_owned(), json!(text));
        if !req.style.trim().is_empty() {
            part.insert(
                "speechMetadata".to_owned(),
                json!({ "style": req.style.trim() }),
            );
        }

        let body = json!({
            "contents": [{ "role": "user", "parts": [Value::Object(part)] }],
            "generationConfig": {
                "responseModalities": ["AUDIO"],
                "speechConfig": {
                    "voiceConfig": {
                        "prebuiltVoiceConfig": {
                            "voiceName": voice
                        }
                    }
                }
            }
        });
        Ok((model, body))
    }
}

impl SpeechGenerator for GeminiProvider {
    fn voices(&self) -> Vec<Voice> {
        VOICES.iter().map(|&(n, t)| Voice::new(n, t)).collect()
    }

    fn default_voice(&self) -> &str {
        DEFAULT_VOICE
    }

    fn as_streaming(self: Arc<Self>) -> Option<Arc<dyn StreamingSpeechGenerator>> {
        Some(self)
    }

    fn generate_speech<'a>(
        &'a self,
        req: SpeechRequest,
    ) -> BoxFuture<'a, Result<SpeechClip, ProviderError>> {
        Box::pin(async move {
            let (model, body) = self.prepare_speech(&req)?;
            let base = self.base_url()?;
            let url = format!("{base}/{GEMINI_API_VERSION}/models/{model}:generateContent");
            let val = self.send_json(self.http.post(&url).json(&body)).await?;
            let parsed: GenerateContentResponse = serde_json::from_value(val).map_err(|e| {
                ProviderError::new(
                    PROVIDER_ID,
                    ErrorKind::Unknown,
                    format!("Gemini returned unreadable speech response: {e}"),
                )
            })?;
            let (pcm, rate) = extract_speech_pcm(&parsed).ok_or_else(|| {
                ProviderError::new(
                    PROVIDER_ID,
                    ErrorKind::Filtered,
                    "Gemini returned no speech for this text.",
                )
            })?;
            let duration_ms = ((pcm.len() as u64) * 1000 / (u64::from(rate) * 2)) as i32;
            Ok(SpeechClip {
                data: wav_from_pcm(&pcm, rate),
                content_type: "audio/wav".to_owned(),
                duration_ms,
                model,
            })
        })
    }
}

impl StreamingSpeechGenerator for GeminiProvider {
    fn stream_speech<'a>(
        &'a self,
        req: SpeechRequest,
        mut on_chunk: Option<SpeechChunkFn>,
    ) -> BoxFuture<'a, Result<SpeechClip, ProviderError>> {
        Box::pin(async move {
            let (model, body) = self.prepare_speech(&req)?;
            let base = self.base_url()?;
            let url =
                format!("{base}/{GEMINI_API_VERSION}/models/{model}:streamGenerateContent?alt=sse");
            let mut resp = self
                .apply_auth(self.http.post(&url).json(&body))
                .send()
                .await
                .map_err(|e| self.map_transport_error(e))?;

            let status = resp.status().as_u16();
            if !(200..300).contains(&status) {
                let retry_after = resp
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .map(parse_retry_after)
                    .unwrap_or(Duration::ZERO);
                let err_body = resp.text().await.unwrap_or_default();
                return Err(self.map_http_error(status, retry_after, &err_body));
            }

            let mut full_pcm: Vec<u8> = Vec::new();
            let mut sample_rate = DEFAULT_PCM_RATE;
            let mut buf = String::new();

            while let Some(bytes) = resp
                .chunk()
                .await
                .map_err(|e| self.map_transport_error(e))?
            {
                buf.push_str(&String::from_utf8_lossy(&bytes));
                while let Some(pos) = buf.find('\n') {
                    let line = buf[..pos].trim_end_matches('\r').to_owned();
                    buf.drain(..=pos);
                    if let Some(data_str) = line.strip_prefix("data:") {
                        let json_str = data_str.trim();
                        if json_str.is_empty() || json_str == "[DONE]" {
                            continue;
                        }
                        if let Ok(parsed) =
                            serde_json::from_str::<GenerateContentResponse>(json_str)
                            && let Some((pcm, rate)) = extract_speech_pcm(&parsed)
                            && !pcm.is_empty()
                        {
                            if rate > 0 {
                                sample_rate = rate;
                            }
                            full_pcm.extend_from_slice(&pcm);
                            if let Some(ref mut cb) = on_chunk {
                                cb(SpeechChunk { pcm, sample_rate })?;
                            }
                        }
                    }
                }
            }
            // Process any trailing data line without newline.
            if let Some(data_str) = buf.trim().strip_prefix("data:") {
                let json_str = data_str.trim();
                if !json_str.is_empty()
                    && json_str != "[DONE]"
                    && let Ok(parsed) = serde_json::from_str::<GenerateContentResponse>(json_str)
                    && let Some((pcm, rate)) = extract_speech_pcm(&parsed)
                    && !pcm.is_empty()
                {
                    if rate > 0 {
                        sample_rate = rate;
                    }
                    full_pcm.extend_from_slice(&pcm);
                    if let Some(ref mut cb) = on_chunk {
                        cb(SpeechChunk { pcm, sample_rate })?;
                    }
                }
            }

            if full_pcm.is_empty() {
                return Err(ProviderError::new(
                    PROVIDER_ID,
                    ErrorKind::Filtered,
                    "Gemini returned no speech for this text.",
                ));
            }
            let duration_ms =
                ((full_pcm.len() as u64) * 1000 / (u64::from(sample_rate) * 2)) as i32;
            Ok(SpeechClip {
                data: wav_from_pcm(&full_pcm, sample_rate),
                content_type: "audio/wav".to_owned(),
                duration_ms,
                model,
            })
        })
    }
}

/// Extracts all audio parts from a single `GenerateContentResponse`.
pub(crate) fn extract_speech_pcm(resp: &GenerateContentResponse) -> Option<(Vec<u8>, u32)> {
    let mut out = Vec::new();
    let mut rate = DEFAULT_PCM_RATE;
    let mut found = false;

    for cand in &resp.candidates {
        let Some(ref content) = cand.content else {
            continue;
        };
        for part in &content.parts {
            let Some(ref inline) = part.inline_data else {
                continue;
            };
            if inline.data.is_empty()
                || !inline.mime_type.to_ascii_lowercase().starts_with("audio/")
            {
                continue;
            }
            let Ok(data) = base64::engine::general_purpose::STANDARD.decode(inline.data.trim())
            else {
                continue;
            };
            if data.is_empty() {
                continue;
            }
            if let Some((pcm, r)) = wav_data(&data) {
                out.extend_from_slice(pcm);
                rate = r;
            } else {
                out.extend_from_slice(&data);
                rate = pcm_rate(&inline.mime_type);
            }
            found = true;
        }
    }
    found.then_some((out, rate))
}

/// Reads `rate=N` from a MIME type like `audio/L16;codec=pcm;rate=24000`.
pub(crate) fn pcm_rate(mt: &str) -> u32 {
    for param in mt.split(';').skip(1) {
        if let Some((k, v)) = param.split_once('=')
            && k.trim().eq_ignore_ascii_case("rate")
            && let Ok(r) = v.trim().parse::<u32>()
            && r > 0
        {
            return r;
        }
    }
    DEFAULT_PCM_RATE
}
