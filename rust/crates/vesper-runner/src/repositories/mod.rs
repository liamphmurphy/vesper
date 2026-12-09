//! Port of `server/internal/repositories`: resolves repository names. Saved
//! sources aid discovery; GitHub's credential is the authority on access.

mod catalog;
mod presets;
mod setup;
pub mod store;
#[cfg(test)]
mod test_support;

pub use catalog::{Entry, Owner, Service, Source, canonical, directory, name, organization};
pub use presets::{OwnerPreset, Presets};
pub use setup::{
    BRANCH_CONFIG, CHECKPOINT_REF_PREFIX, LEGACY_CHECKPOINT_PREFIX, fetch_checkpoint,
    pre_push_hook, setup_script, setup_script_with_fork,
};
