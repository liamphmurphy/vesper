//! Provider-agnostic traits and request/response types for image, music, video,
//! and speech generation backends.
//! Ported from `server/internal/media/provider.go`.

use std::fmt;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};

use super::errors::ProviderError;

/// Identifies one generation surface a [`Provider`] can implement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Capability {
    Image,
    Music,
    Video,
    Tts,
    Script,
}

impl Capability {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Music => "music",
            Self::Video => "video",
            Self::Tts => "tts",
            Self::Script => "script",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "image" => Some(Self::Image),
            "music" => Some(Self::Music),
            "video" => Some(Self::Video),
            "tts" => Some(Self::Tts),
            "script" => Some(Self::Script),
            _ => None,
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Every supported capability in display order.
pub const ALL_CAPABILITIES: &[Capability] = &[
    Capability::Image,
    Capability::Music,
    Capability::Video,
    Capability::Tts,
    Capability::Script,
];

/// Base contract implemented by every media backend.
pub trait Provider: Send + Sync {
    fn id(&self) -> &str;
    fn label(&self) -> &str;
    /// Verifies configuration and reachability without generating media.
    fn check(&self) -> BoxFuture<'_, Result<(), ProviderError>>;

    fn as_music(self: Arc<Self>) -> Option<Arc<dyn MusicGenerator>> {
        None
    }
    fn as_video(self: Arc<Self>) -> Option<Arc<dyn VideoGenerator>> {
        None
    }
    fn as_speech(self: Arc<Self>) -> Option<Arc<dyn SpeechGenerator>> {
        None
    }
    fn as_streaming_speech(self: Arc<Self>) -> Option<Arc<dyn StreamingSpeechGenerator>> {
        None
    }
    fn as_image(self: Arc<Self>) -> Option<Arc<dyn ImageGenerator>> {
        None
    }
}

/// Controls clip vs. full-track generation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MusicLength {
    #[default]
    Clip,
    Full,
}

impl MusicLength {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "" | "clip" => Some(Self::Clip),
            "full" => Some(Self::Full),
            _ => None,
        }
    }
}

/// Music generation request across all adapters.
#[derive(Debug, Clone, Default)]
pub struct MusicRequest {
    pub title: String,
    pub prompt: String,
    pub lyrics: String,
    pub instrumental: bool,
    pub length: MusicLength,
    pub duration_sec: u32,
    pub model: String,
}

/// Progress update during a blocking music generation call.
#[derive(Debug, Clone)]
pub struct MusicProgress {
    pub percent: i32,
    pub note: String,
}

/// Normalized audio payload returned by an adapter.
#[derive(Debug, Clone, Default)]
pub struct AudioClip {
    pub data: Vec<u8>,
    pub content_type: String,
    pub filename_ext: String,
    pub duration_ms: i32,
    pub generated_lyrics: String,
    pub model: String,
}

/// Progress callback for [`MusicGenerator::generate_music`].
pub type MusicProgressFn = Arc<dyn Fn(MusicProgress) + Send + Sync>;

/// Implemented by providers that generate music tracks.
pub trait MusicGenerator: Provider {
    fn generate_music<'a>(
        &'a self,
        req: MusicRequest,
        on_progress: Option<MusicProgressFn>,
    ) -> BoxFuture<'a, Result<AudioClip, ProviderError>>;
}

/// Image frame passed as a first/last keyframe or reference image.
#[derive(Debug, Clone, Default)]
pub struct VideoFrame {
    pub data: Vec<u8>,
    pub content_type: String,
}

/// Video generation request across all adapters.
#[derive(Debug, Clone, Default)]
pub struct VideoRequest {
    pub prompt: String,
    pub first_frame: Option<VideoFrame>,
    pub last_frame: Option<VideoFrame>,
    pub reference_images: Vec<VideoFrame>,
    pub aspect_ratio: String,
    pub duration_sec: u32,
    pub model: String,
    pub previous_interaction_id: String,
}

/// Progress update during a blocking video generation call.
#[derive(Debug, Clone)]
pub struct VideoProgress {
    pub percent: i32,
    pub note: String,
}

/// Normalized video payload returned by an adapter.
#[derive(Debug, Clone, Default)]
pub struct VideoClip {
    pub data: Vec<u8>,
    pub content_type: String,
    pub filename_ext: String,
    pub duration_ms: i32,
    pub model: String,
    pub interaction_id: String,
}

/// Progress callback for [`VideoGenerator::generate_video`].
pub type VideoProgressFn = Arc<dyn Fn(VideoProgress) + Send + Sync>;

/// Implemented by providers that generate video clips.
pub trait VideoGenerator: Provider {
    fn generate_video<'a>(
        &'a self,
        req: VideoRequest,
        on_progress: Option<VideoProgressFn>,
    ) -> BoxFuture<'a, Result<VideoClip, ProviderError>>;
}

/// Text-to-speech request across all adapters.
#[derive(Debug, Clone, Default)]
pub struct SpeechRequest {
    /// Plain prose, already stripped of markdown.
    pub text: String,
    /// Adapter's voice name; empty takes the adapter's default.
    pub voice: String,
    /// Short natural-language delivery direction (`"warm, unhurried"`).
    pub style: String,
    pub model: String,
}

/// Normalized speech payload returned by an adapter (WAV).
#[derive(Debug, Clone, Default)]
pub struct SpeechClip {
    pub data: Vec<u8>,
    pub content_type: String,
    pub duration_ms: i32,
    pub model: String,
}

/// One voice an adapter offers, with a short description of its tone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Voice {
    pub name: String,
    pub tone: String,
}

impl Voice {
    pub fn new(name: impl Into<String>, tone: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            tone: tone.into(),
        }
    }
}

/// Implemented by providers that synthesize speech.
pub trait SpeechGenerator: Provider {
    fn voices(&self) -> Vec<Voice>;
    fn default_voice(&self) -> &str;
    fn generate_speech<'a>(
        &'a self,
        req: SpeechRequest,
    ) -> BoxFuture<'a, Result<SpeechClip, ProviderError>>;

    fn as_streaming(self: Arc<Self>) -> Option<Arc<dyn StreamingSpeechGenerator>> {
        None
    }
}

/// One incremental slice of 16-bit signed little-endian mono PCM.
#[derive(Debug, Clone)]
pub struct SpeechChunk {
    pub pcm: Vec<u8>,
    pub sample_rate: u32,
}

/// Chunk callback for [`StreamingSpeechGenerator::stream_speech`].
pub type SpeechChunkFn = Box<dyn FnMut(SpeechChunk) -> Result<(), ProviderError> + Send>;

/// Optionally implemented by speech providers that emit PCM chunks as
/// synthesis progresses, while still returning the complete WAV clip at the end.
pub trait StreamingSpeechGenerator: SpeechGenerator {
    fn stream_speech<'a>(
        &'a self,
        req: SpeechRequest,
        on_chunk: Option<SpeechChunkFn>,
    ) -> BoxFuture<'a, Result<SpeechClip, ProviderError>>;
}

/// Reference image passed into an image generation request.
#[derive(Debug, Clone, Default)]
pub struct ImageReference {
    /// `"persona"`, `"person"`, or `""`.
    pub role: String,
    pub data: Vec<u8>,
    pub content_type: String,
}

/// Image generation request across all adapters.
#[derive(Debug, Clone, Default)]
pub struct ImageRequest {
    pub prompt: String,
    pub references: Vec<ImageReference>,
    pub model: String,
    pub aspect_ratio: String,
    pub image_size: String,
}

/// Normalized image payload returned by an adapter.
#[derive(Debug, Clone, Default)]
pub struct GeneratedImage {
    pub data: Vec<u8>,
    pub content_type: String,
    pub filename_ext: String,
    pub model: String,
}

/// Implemented by providers that generate images directly.
pub trait ImageGenerator: Provider {
    fn generate_image<'a>(
        &'a self,
        req: ImageRequest,
    ) -> BoxFuture<'a, Result<GeneratedImage, ProviderError>>;
}
