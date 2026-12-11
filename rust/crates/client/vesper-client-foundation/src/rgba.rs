//! Portable sRGB color record shared across shell theme tokens and scene motion/palettes.

/// RGBA color components in `0.0..=1.0`.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShNavRgba {
    pub red: f64,
    pub green: f64,
    pub blue: f64,
    pub alpha: f64,
}
