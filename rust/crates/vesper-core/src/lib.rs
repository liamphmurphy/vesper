//! Layer 1 server foundation shared by every Rust server crate. Each module
//! ports one Go package from `server/internal` and keeps its on-disk and
//! on-wire formats byte-compatible, so Go and Rust binaries can run against
//! the same data directory until the Phase 4 cutover.

pub mod auth; // server/internal/auth (crypto only; DB queries live in vesper-db)
pub mod blob; // server/internal/blob
pub mod config; // server/internal/config
pub mod error; // server/internal/apperr
pub mod httpclient; // SSRF-safe client from server/internal/usersecrets/send.go
pub mod pageview; // server/internal/pageview
pub mod pgembed; // server/internal/pgembed
pub mod secrets; // server/internal/secrets (Box only)
pub mod secretscan; // memory.DetectSecret + msgbridge.ScrubSecrets
pub mod youtube; // transcript.VideoID / VideoIDs
