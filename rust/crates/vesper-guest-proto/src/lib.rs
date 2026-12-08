//! Host <-> microVM guest agent wire protocol, ported from
//! `server/internal/guestproto`. Frames are byte-compatible with the Go
//! guest agent so either side can be swapped independently.
