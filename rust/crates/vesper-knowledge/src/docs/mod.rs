//! Port of `server/internal/docs`: the Docs app. A document is a text canvas;
//! one started from the app lives in its own chat in the person's Docs space.
//!
//! `docs.go` → `service.rs`. The one cross-crate call (`runs.Service.StartChat`)
//! goes through the [`ports::ChatStarter`] stand-in.

pub mod ports;
pub mod service;

pub use ports::{ChatStarter, StartChatInput};
pub use service::{
    APP_NAME, LIBRARY_CONTENT_TYPE, SPACE_INSTRUCTIONS, Service, UNTITLED_TITLE, library_filename,
    library_key, library_title, wiki_body, wiki_path,
};

#[cfg(test)]
mod tests;
