//! Port of `server/internal/speech`.
//!
//! Turns a persona's reply into what its voice reads aloud, wraps/extracts
//! 16-bit mono PCM WAV audio, and coordinates in-flight speech pre-synthesis.

pub mod broker;
pub mod speakable;
pub mod wav;

pub use broker::{Broker, CACHE_VERSION, ChunkSink, SynthesizedClip, cache_hash};
pub use speakable::{LEAD_MIN_WORDS, MAX_WORDS, speakable, split_lead};
pub use wav::{DEFAULT_PCM_RATE, wav_data, wav_from_pcm};
