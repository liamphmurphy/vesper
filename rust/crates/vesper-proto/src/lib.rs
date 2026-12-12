//! Layer 0 of the Rust server: the JSON wire types the Go server emits today,
//! shared by the Rust server port and `vesper-client`.
//!
//! # The Layer 0 rule
//!
//! This crate depends on `serde` and `serde_json` and nothing else. No async
//! runtime, database, HTTP framework or FFI crate (tokio, sqlx, axum, uniffi)
//! may ever be added: `vesper-client` links it into the iOS/macOS
//! XCFramework, and every dependency here ships in the app. Types are plain
//! data: no I/O, no clocks, no global state.
//!
//! Dependency direction is one-way. Server crates may depend on
//! `vesper-proto`; `vesper-proto` depends on no workspace crate, and
//! `vesper-client` may depend on `vesper-proto` but never on a server crate.
//!
//! # Wire compatibility
//!
//! Each type is a port of a Go struct and keeps its JSON byte-for-byte:
//! field names, field order (Go's `encoding/json` writes fields in struct
//! declaration order, which is why Rust field order here sometimes looks
//! alphabetical), `omitempty` (mapped to `skip_serializing_if`) and enum
//! string values. Two differences from Go's encoder are not modelled:
//!
//! - Go escapes `<`, `>`, `&`, U+2028 and U+2029 in strings as `\u003c`
//!   etc.; `serde_json` writes them literally. Both decode to the same value.
//! - Handlers that use `json.NewEncoder(w).Encode` (errors, auth status)
//!   append a trailing `\n` after the body; that is framing, not the type.
//!
//! Decoding is lenient where Go's is: a missing field takes its zero value
//! (`#[serde(default)]`) and unknown fields are ignored. Go also matches field
//! names case-insensitively on decode; serde does not.

pub mod auth;
pub mod error;
pub mod events;
pub mod health;
pub mod local_runner;
pub mod runner_node;
