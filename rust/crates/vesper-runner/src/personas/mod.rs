//! A person's Assistant personas, ported from `server/internal/personas`
//! (wiki: Architecture/ADR - Assistant personas).
//!
//! - [`service`]: create, edit, delete and default-swap personas
//!   (`personas.go`), with [`store`] holding the sqlc queries they run.
//! - [`avatar`] and [`avatar_from_image`]: uploaded and generated avatars.
//! - [`character`]: the animated SVG character whitelist.
//! - [`repos`]: repository URLs, slugs and work branch names.
//! - [`prgates_policy`]: the part of `server/internal/prgates` a persona
//!   stores.

pub mod avatar;
pub mod avatar_from_image;
pub mod character;
pub mod prgates_policy;
pub mod repos;
pub mod service;
pub mod store;

pub use service::{
    Draft, NewInput, Owner, Patch, Service, check_draft, create_locked, lock_owner, notify_chats,
    seed_default,
};
pub use store::Persona;

#[cfg(test)]
pub(crate) mod db_tests;
