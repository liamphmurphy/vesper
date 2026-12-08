//! Host <-> microVM guest agent wire protocol, ported from
//! `server/internal/guestproto`. Frames are byte-compatible with the Go
//! guest agent so either side can be swapped independently.
//!
//! - [`proto`]: ports, frame types, op names, message structs and the framing
//!   (`[type u8][id u32 BE][len u32 BE][data]`, see its module docs).
//! - [`client`]: the host's async client, one connection per call.
//! - [`mac`]: the `mac` broker API types and manifest framing.
//!
//! JSON is written the way Go's `encoding/json` writes it (HTML-escaped
//! strings, base64 `[]byte`, struct-order fields, sorted map keys), so the
//! bytes on the wire equal the Go implementation's.

pub mod client;
mod error;
mod json;
pub mod mac;
pub mod proto;

pub use client::{Client, Dial, KILL_GRACE, RemoteFile, RemoteProcess, RemoteStdin};
pub use error::{Error, Result};
pub use mac::*;
pub use proto::*;
