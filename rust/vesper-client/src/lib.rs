//! Vesper's portable client core: logic the native shells (the Mac app, the iPhone companion,
//! a future Linux shell) share, exposed to Swift through UniFFI proc macros.
//!
//! Keep the FFI surface coarse: one call in, one typed value out. Exports are synchronous pure
//! transforms or one-way async calls the shell awaits; never call back into the shell while
//! holding a lock (AGENTS.md, "Rust client core").

pub mod api;
pub mod domains;
pub mod ffi_guard;
pub mod layout;
pub mod markdown;
pub mod rich_blocks;
pub mod scenes;
pub mod shell;
pub mod store;

uniffi::setup_scaffolding!();
