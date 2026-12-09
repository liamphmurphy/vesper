//! Port of `server/internal/recordings`.
//!
//! Implements the Bot-Free Local Meeting & Audio Recorder backend: recording
//! lifecycle, audio blob storage, transcript segment merging, full-text
//! transcript search, speaker voiceprint diarization, live Meeting Co-Pilot
//! context surfacing, commitment extraction, and Knowledge Markdown export.

pub mod copilot;
pub mod diarization;
pub mod ports;
pub mod service;

pub use copilot::{
    ExtractCommitmentsResult, FuseExportResult, LiveCopilotResult, format_fused_markdown,
};
pub use diarization::{
    DEFAULT_VOICEPRINT_MATCH_THRESHOLD, MatchSpeakersInput, MatchSpeakersResult, MatchedSpeaker,
    SpeakerClusterInput, SpeakerVoiceprint, UpsertVoiceprintInput, cosine_similarity,
};
pub use ports::{
    CreateReminderInput, KIND_CALENDAR, KIND_MAIL, KIND_PAGE, KIND_RECORDING, OnRecordingReadyFn,
    ReminderFilter, ReminderSyncer, SemanticMatch, SemanticSearchQuery, SemanticSearcher,
    WikiExporter, WikiSave, WikiSaveMode, WikiSaveResult,
};
pub use service::{
    ActionItem, AudioStream, CopilotHint, CreateInput, DEFAULT_MAX_AUDIO_BYTES, DIARIZATION_LIVE,
    DIARIZATION_MANUAL, DIARIZATION_MATCHED, DIARIZATION_NONE, ListFilter, MeetingAttendee,
    Recording, SOURCE_MEETING, SOURCE_SESSION, SOURCE_VOICE_MEMO, STATUS_FAILED, STATUS_READY,
    STATUS_RECORDING, STATUS_TRANSCRIBING, SearchHit, Service, SpeakerRename, TranscriptSegment,
    UpdateInput, format_markdown, format_timestamp, format_transcript, normalize_audio_mime,
};
