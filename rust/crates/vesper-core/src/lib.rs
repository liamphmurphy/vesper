//! Layer 1 server foundation shared by every Rust server crate.

pub mod auth; // crypto only; DB queries live in vesper-db
pub mod blob; // local-directory blob store
pub mod config; // environment configuration
pub mod error; // domain errors
pub mod httpclient; // SSRF-safe client
pub mod lfs; // Git LFS pointer parsing, validation, and staging manifest types
pub mod pageview; // trusted knowledge viewer
pub mod pgembed; // embedded Postgres
pub mod secrets; // secret encryption (Box only)
pub mod secretscan; // credential detection and outbound scrubbing
pub mod space_resources; // server-clamped per-Space resource overrides
pub mod youtube; // video ID extraction
