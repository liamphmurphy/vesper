//! Cross-platform desktop shell runtime for Vesper.
//!
//! Provides portable path resolution (`paths`), child stack supervision and
//! single-instance/deep-link IPC (`supervisor`), secret storage (`secrets`),
//! and host virtualization/OS capability adapters (`platform`).

pub mod paths;
pub mod platform;
pub mod secrets;
pub mod supervisor;
