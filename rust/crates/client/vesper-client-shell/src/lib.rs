//! Shell navigation, workspace coordination, native bridge, settings, and core app policies.

pub mod bridge;
pub mod nav;
pub mod settings;
pub mod workspace;

uniffi::setup_scaffolding!();
