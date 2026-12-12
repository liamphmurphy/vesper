//! Portable engineering and personal workbench domains shared across native shells.

pub mod custom_app_runtime;
pub mod desktop_plugins;
pub mod engineering;
pub mod meeting_capture_dsp;
pub mod personal;

uniffi::setup_scaffolding!();
