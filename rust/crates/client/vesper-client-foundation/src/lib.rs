//! Shared leaf primitives for Vesper's portable client subcrates.

pub mod embedded_block;
pub mod ffi_guard;
pub mod int;
pub mod json_value;
pub mod layout;
pub mod rfc3339;
pub mod rgba;

pub use embedded_block::{
    EmBlockKind, em_block_classify, em_block_is_rendered_once, em_block_saves_to_library,
    em_sha256_hex,
};
pub use int::FoInt;
pub use json_value::{FoDecodeError, FoJsonValue, fo_decode_json};
pub use rfc3339::parse_rfc3339;
pub use rgba::ShNavRgba;

uniffi::setup_scaffolding!();
