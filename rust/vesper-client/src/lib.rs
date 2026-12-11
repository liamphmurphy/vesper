//! Vesper's portable client core: logic the native shells (the Mac app, the iPhone companion,
//! a future Linux shell) share, exposed to Swift through UniFFI proc macros.
//!
//! Keep the FFI surface coarse: one call in, one typed value out. Exports are synchronous pure
//! transforms or one-way async calls the shell awaits; never call back into the shell while
//! holding a lock (AGENTS.md, "Rust client core").

pub use vesper_client_api as api;
pub mod domains;
pub use vesper_client_foundation::{ffi_guard, layout};
pub use vesper_client_markdown as markdown;
pub mod rich_blocks;
pub mod scenes;
pub mod shell;
pub mod store;

vesper_client_foundation::uniffi_reexport_scaffolding!();
vesper_client_api::uniffi_reexport_scaffolding!();
vesper_client_markdown::uniffi_reexport_scaffolding!();
uniffi::setup_scaffolding!();
