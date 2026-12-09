//! Deterministic, offline fake media providers for tests.
//! Ported from `server/internal/media/providers/fake/fake.go`.

use std::f64::consts::PI;
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use tokio::sync::Notify;

use crate::media::descriptor::{Descriptor, FieldOption, FieldSpec};
use crate::media::errors::ProviderError;
use crate::media::provider::{
    AudioClip, Capability, GeneratedImage, ImageGenerator, ImageRequest, MusicGenerator,
    MusicProgress, MusicProgressFn, MusicRequest, Provider, SpeechClip, SpeechGenerator,
    SpeechRequest, VideoClip, VideoGenerator, VideoProgress, VideoProgressFn, VideoRequest, Voice,
};
use crate::media::registry::{Entry, Registry};

pub const PROVIDER_ID: &str = "fake";
pub const VIDEO_PROVIDER_ID: &str = "fake-video";
pub const SPEECH_PROVIDER_ID: &str = "fake-speech";
pub const IMAGE_PROVIDER_ID: &str = "fake-image";

/// Valid 1x1 PNG returned by [`ImageProvider`] when `Controller::image_data` is empty.
pub const FAKE_IMAGE_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x08, 0xd7, 0x63, 0xf8, 0xcf, 0xc0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xdd, 0x8d, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
    0x44, 0xae, 0x42, 0x60, 0x82,
];

/// Placeholder payload [`VideoProvider`] returns.
pub const FAKE_VIDEO_MP4: &[u8] = b"fake-mp4";

pub type VideoErrFn = Arc<dyn Fn(&VideoRequest) -> Option<ProviderError> + Send + Sync>;
pub type ImageErrFn = Arc<dyn Fn(&ImageRequest) -> Option<ProviderError> + Send + Sync>;

/// Lets tests inject delays, blocking, errors, or custom media clips.
#[derive(Default)]
pub struct Controller {
    pub state: Mutex<ControllerState>,
}

#[derive(Default)]
pub struct ControllerState {
    pub check_err: Option<ProviderError>,
    pub generate_err: Option<ProviderError>,
    pub block: Option<Arc<Notify>>,
    pub calls: Vec<MusicRequest>,
    pub clip_data: Vec<u8>,

    pub video_calls: Vec<VideoRequest>,
    pub video_err: Option<VideoErrFn>,
    pub video_block: Option<Arc<Notify>>,

    pub speech_calls: Vec<SpeechRequest>,
    pub speech_err: Option<ProviderError>,

    pub image_calls: Vec<ImageRequest>,
    pub image_err: Option<ImageErrFn>,
    pub image_data: Vec<u8>,
}

impl Controller {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn set_video(&self, err_for: Option<VideoErrFn>, block: Option<Arc<Notify>>) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.video_err = err_for;
        st.video_block = block;
    }

    pub fn video_requests(&self) -> Vec<VideoRequest> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .video_calls
            .clone()
    }

    pub fn speech_requests(&self) -> Vec<SpeechRequest> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .speech_calls
            .clone()
    }

    pub fn image_requests(&self) -> Vec<ImageRequest> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .image_calls
            .clone()
    }

    pub fn music_requests(&self) -> Vec<MusicRequest> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .calls
            .clone()
    }
}

/// Registers the fake music provider on `reg`.
pub fn register(reg: &Registry, ctrl: Arc<Controller>) {
    reg.register(Entry {
        descriptor: Descriptor {
            id: PROVIDER_ID.to_owned(),
            label: "Fake Music".to_owned(),
            description: "Deterministic test music provider.".to_owned(),
            capabilities: vec![Capability::Music],
            coming_soon: false,
            fields: vec![
                FieldSpec {
                    key: "mode".to_owned(),
                    label: "Mode".to_owned(),
                    kind: "segmented".to_owned(),
                    default: "fast".to_owned(),
                    options: vec![
                        FieldOption::new("fast", "Fast"),
                        FieldOption::new("slow", "Slow"),
                    ],
                    ..Default::default()
                },
                FieldSpec {
                    key: "api_key".to_owned(),
                    label: "API Key".to_owned(),
                    kind: "secret".to_owned(),
                    required: true,
                    placeholder: "fake-key".to_owned(),
                    ..Default::default()
                },
            ],
        },
        check_availability: Some(Arc::new(|cfg| {
            if cfg.secrets.get("api_key").is_none_or(String::is_empty) {
                (false, "Fake Music API key is not configured.".to_owned())
            } else {
                (true, String::new())
            }
        })),
        new_provider: Some(Arc::new(move |_| {
            Ok(Arc::new(FakeMusicProvider {
                ctrl: Arc::clone(&ctrl),
            }))
        })),
    });
}

/// Registers the fake video provider on `reg`.
pub fn register_video(reg: &Registry, ctrl: Arc<Controller>) {
    reg.register(Entry {
        descriptor: Descriptor {
            id: VIDEO_PROVIDER_ID.to_owned(),
            label: "Fake Video".to_owned(),
            description: "Deterministic test video provider.".to_owned(),
            capabilities: vec![Capability::Video],
            coming_soon: false,
            fields: vec![FieldSpec {
                key: "api_key".to_owned(),
                label: "API Key".to_owned(),
                kind: "secret".to_owned(),
                required: true,
                ..Default::default()
            }],
        },
        check_availability: Some(Arc::new(|cfg| {
            if cfg.secrets.get("api_key").is_none_or(String::is_empty) {
                (false, "Fake Video API key is not configured.".to_owned())
            } else {
                (true, String::new())
            }
        })),
        new_provider: Some(Arc::new(move |_| {
            Ok(Arc::new(FakeVideoProvider {
                ctrl: Arc::clone(&ctrl),
            }))
        })),
    });
}

/// Registers the fake speech provider on `reg`.
pub fn register_speech(reg: &Registry, ctrl: Arc<Controller>) {
    reg.register(Entry {
        descriptor: Descriptor {
            id: SPEECH_PROVIDER_ID.to_owned(),
            label: "Fake Speech".to_owned(),
            description: "Deterministic test speech provider.".to_owned(),
            capabilities: vec![Capability::Tts],
            coming_soon: false,
            fields: vec![FieldSpec {
                key: "api_key".to_owned(),
                label: "API Key".to_owned(),
                kind: "secret".to_owned(),
                required: true,
                ..Default::default()
            }],
        },
        check_availability: Some(Arc::new(|cfg| {
            if cfg.secrets.get("api_key").is_none_or(String::is_empty) {
                (false, "Fake Speech API key is not configured.".to_owned())
            } else {
                (true, String::new())
            }
        })),
        new_provider: Some(Arc::new(move |_| {
            Ok(Arc::new(FakeSpeechProvider {
                ctrl: Arc::clone(&ctrl),
            }))
        })),
    });
}

/// Registers a fake image provider under `id` (defaulting to
/// [`IMAGE_PROVIDER_ID`]) on `reg`.
pub fn register_image(reg: &Registry, id: &str, ctrl: Arc<Controller>) {
    let id = if id.is_empty() {
        IMAGE_PROVIDER_ID.to_owned()
    } else {
        id.to_owned()
    };
    let id_for_factory = id.clone();
    reg.register(Entry {
        descriptor: Descriptor {
            id,
            label: "Fake Image".to_owned(),
            description: "Deterministic test image provider.".to_owned(),
            capabilities: vec![Capability::Image],
            coming_soon: false,
            fields: vec![
                FieldSpec {
                    key: "api_key".to_owned(),
                    label: "API Key".to_owned(),
                    kind: "secret".to_owned(),
                    required: true,
                    ..Default::default()
                },
                FieldSpec {
                    key: "image_model".to_owned(),
                    label: "Image Model".to_owned(),
                    kind: "select".to_owned(),
                    default: "fake-nano-banana".to_owned(),
                    options: vec![
                        FieldOption::new("fake-nano-banana", "Fake Nano Banana"),
                        FieldOption::new("fake-nano-banana-fast", "Fake Nano Banana Fast"),
                    ],
                    ..Default::default()
                },
            ],
        },
        check_availability: Some(Arc::new(|cfg| {
            if cfg.secrets.get("api_key").is_none_or(String::is_empty) {
                (
                    false,
                    "Add a Gemini API key in Settings → Workspace → Media providers.".to_owned(),
                )
            } else {
                (true, String::new())
            }
        })),
        new_provider: Some(Arc::new(move |cfg| {
            let model = cfg
                .settings
                .get("image_model")
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| "fake-nano-banana".to_owned());
            Ok(Arc::new(FakeImageProvider {
                id: id_for_factory.clone(),
                model,
                ctrl: Arc::clone(&ctrl),
            }))
        })),
    });
}

pub struct FakeMusicProvider {
    ctrl: Arc<Controller>,
}

impl Provider for FakeMusicProvider {
    fn id(&self) -> &str {
        PROVIDER_ID
    }
    fn label(&self) -> &str {
        "Fake Music"
    }
    fn check(&self) -> BoxFuture<'_, Result<(), ProviderError>> {
        Box::pin(async move {
            let err = self
                .ctrl
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .check_err
                .clone();
            match err {
                Some(e) => Err(e),
                None => Ok(()),
            }
        })
    }
    fn as_music(self: Arc<Self>) -> Option<Arc<dyn MusicGenerator>> {
        Some(self)
    }
}

impl MusicGenerator for FakeMusicProvider {
    fn generate_music<'a>(
        &'a self,
        req: MusicRequest,
        on_progress: Option<MusicProgressFn>,
    ) -> BoxFuture<'a, Result<AudioClip, ProviderError>> {
        Box::pin(async move {
            let (block, err, custom) = {
                let mut st = self.ctrl.state.lock().unwrap_or_else(|e| e.into_inner());
                st.calls.push(req);
                (
                    st.block.clone(),
                    st.generate_err.clone(),
                    st.clip_data.clone(),
                )
            };
            if let Some(ref cb) = on_progress {
                cb(MusicProgress {
                    percent: 25,
                    note: "Synthesizing track…".to_owned(),
                });
            }
            if let Some(notify) = block {
                notify.notified().await;
            }
            if let Some(e) = err {
                return Err(e);
            }
            if let Some(ref cb) = on_progress {
                cb(MusicProgress {
                    percent: 80,
                    note: "Finalizing audio…".to_owned(),
                });
            }
            let data = if custom.is_empty() {
                sine_wav(8000, 2)
            } else {
                custom
            };
            Ok(AudioClip {
                data,
                content_type: "audio/wav".to_owned(),
                filename_ext: ".wav".to_owned(),
                duration_ms: 2000,
                generated_lyrics: String::new(),
                model: "fake-lyria".to_owned(),
            })
        })
    }
}

pub struct FakeVideoProvider {
    ctrl: Arc<Controller>,
}

impl Provider for FakeVideoProvider {
    fn id(&self) -> &str {
        VIDEO_PROVIDER_ID
    }
    fn label(&self) -> &str {
        "Fake Video"
    }
    fn check(&self) -> BoxFuture<'_, Result<(), ProviderError>> {
        Box::pin(async move {
            let err = self
                .ctrl
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .check_err
                .clone();
            match err {
                Some(e) => Err(e),
                None => Ok(()),
            }
        })
    }
    fn as_video(self: Arc<Self>) -> Option<Arc<dyn VideoGenerator>> {
        Some(self)
    }
}

impl VideoGenerator for FakeVideoProvider {
    fn generate_video<'a>(
        &'a self,
        req: VideoRequest,
        on_progress: Option<VideoProgressFn>,
    ) -> BoxFuture<'a, Result<VideoClip, ProviderError>> {
        Box::pin(async move {
            let (n, block, err_for) = {
                let mut st = self.ctrl.state.lock().unwrap_or_else(|e| e.into_inner());
                st.video_calls.push(req.clone());
                (
                    st.video_calls.len(),
                    st.video_block.clone(),
                    st.video_err.clone(),
                )
            };
            if let Some(ref cb) = on_progress {
                cb(VideoProgress {
                    percent: 30,
                    note: "Rendering clip…".to_owned(),
                });
            }
            if let Some(notify) = block {
                notify.notified().await;
            }
            if let Some(ref f) = err_for
                && let Some(e) = f(&req)
            {
                return Err(e);
            }
            Ok(VideoClip {
                data: FAKE_VIDEO_MP4.to_vec(),
                content_type: "video/mp4".to_owned(),
                filename_ext: ".mp4".to_owned(),
                duration_ms: (req.duration_sec as i32) * 1000,
                model: "fake-omni".to_owned(),
                interaction_id: format!("fake-interaction-{n}"),
            })
        })
    }
}

pub struct FakeSpeechProvider {
    ctrl: Arc<Controller>,
}

impl Provider for FakeSpeechProvider {
    fn id(&self) -> &str {
        SPEECH_PROVIDER_ID
    }
    fn label(&self) -> &str {
        "Fake Speech"
    }
    fn check(&self) -> BoxFuture<'_, Result<(), ProviderError>> {
        Box::pin(async { Ok(()) })
    }
    fn as_speech(self: Arc<Self>) -> Option<Arc<dyn SpeechGenerator>> {
        Some(self)
    }
}

impl SpeechGenerator for FakeSpeechProvider {
    fn voices(&self) -> Vec<Voice> {
        vec![Voice::new("Kore", "Firm"), Voice::new("Sulafat", "Warm")]
    }
    fn default_voice(&self) -> &str {
        "Kore"
    }
    fn generate_speech<'a>(
        &'a self,
        req: SpeechRequest,
    ) -> BoxFuture<'a, Result<SpeechClip, ProviderError>> {
        Box::pin(async move {
            let err = {
                let mut st = self.ctrl.state.lock().unwrap_or_else(|e| e.into_inner());
                st.speech_calls.push(req);
                st.speech_err.clone()
            };
            if let Some(e) = err {
                return Err(e);
            }
            Ok(SpeechClip {
                data: sine_wav(8000, 1),
                content_type: "audio/wav".to_owned(),
                duration_ms: 1000,
                model: "fake-tts".to_owned(),
            })
        })
    }
}

pub struct FakeImageProvider {
    id: String,
    model: String,
    ctrl: Arc<Controller>,
}

impl Provider for FakeImageProvider {
    fn id(&self) -> &str {
        &self.id
    }
    fn label(&self) -> &str {
        "Fake Image"
    }
    fn check(&self) -> BoxFuture<'_, Result<(), ProviderError>> {
        Box::pin(async { Ok(()) })
    }
    fn as_image(self: Arc<Self>) -> Option<Arc<dyn ImageGenerator>> {
        Some(self)
    }
}

impl ImageGenerator for FakeImageProvider {
    fn generate_image<'a>(
        &'a self,
        req: ImageRequest,
    ) -> BoxFuture<'a, Result<GeneratedImage, ProviderError>> {
        Box::pin(async move {
            let (err_for, custom) = {
                let mut st = self.ctrl.state.lock().unwrap_or_else(|e| e.into_inner());
                st.image_calls.push(req.clone());
                (st.image_err.clone(), st.image_data.clone())
            };
            if let Some(ref f) = err_for
                && let Some(e) = f(&req)
            {
                return Err(e);
            }
            let data = if custom.is_empty() {
                FAKE_IMAGE_PNG.to_vec()
            } else {
                custom
            };
            let model = if req.model.is_empty() {
                self.model.clone()
            } else {
                req.model
            };
            Ok(GeneratedImage {
                data,
                content_type: "image/png".to_owned(),
                filename_ext: ".png".to_owned(),
                model,
            })
        })
    }
}

/// Builds a valid mono 16-bit PCM WAV file that rises from quiet to loud so
/// waveform peak extraction yields non-zero dynamic buckets.
pub fn sine_wav(rate: u32, seconds: u32) -> Vec<u8> {
    let n = (rate as usize) * (seconds as usize);
    let mut pcm = Vec::with_capacity(n * 2);
    for i in 0..n {
        let amp = if i >= n / 2 { 0.85 } else { 0.1 };
        let v = (amp * (2.0 * PI * 440.0 * (i as f64) / f64::from(rate)).sin() * 32767.0) as i16;
        pcm.extend_from_slice(&v.to_le_bytes());
    }
    crate::speech::wav::wav_from_pcm(&pcm, rate)
}
