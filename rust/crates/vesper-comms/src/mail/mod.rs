//! Mail: IMAP sync, SMTP sending, CardDAV contacts, Mail Butler triage and the radar.

pub mod address;
pub mod carddav;
pub mod client;
pub mod compose;
pub mod imap;
pub mod mime;
pub mod queries;
pub mod radar;
pub mod service;
pub mod smtp;
pub mod types;

#[cfg(test)]
mod testutil;
