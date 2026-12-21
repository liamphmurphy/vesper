//! Layer 0 of the Rust server: the JSON wire types the server emits,
//! shared by the Rust server and `vesper-client`.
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
//! Each type keeps a fixed JSON shape: field names, field order (struct
//! declaration order, which is why Rust field order here sometimes looks
//! alphabetical), `omitempty` (mapped to `skip_serializing_if`) and enum
//! string values. Two details are not modelled:
//!
//! - Some encoders escape `<`, `>`, `&`, U+2028 and U+2029 in strings as
//!   `\u003c` etc.; `serde_json` writes them literally. Both decode to the
//!   same value.
//! - Handlers append a trailing `\n` after the body of errors and auth
//!   status; that is framing, not the type.
//!
//! Decoding is lenient: a missing field takes its zero value
//! (`#[serde(default)]`) and unknown fields are ignored. Field names are
//! matched case-sensitively.

pub mod auth;
pub mod codechanges;
pub mod composition;
pub mod error;
pub mod events;
pub mod health;
pub mod photos;
pub mod subject;
