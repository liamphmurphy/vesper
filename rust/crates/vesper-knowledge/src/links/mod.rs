//! Port of `server/internal/links`.
//!
//! Parses, resolves and indexes `[[wikilinks]]`. It sits below artifacts and
//! tracker, which call [`index`] whenever markdown they own is saved, so
//! backlinks stay current wherever a link is written.
//!
//! Go passes a `*store.Queries` (a pool or a transaction); here the database
//! entry points take `&mut PgConnection`, which a pooled connection or a
//! `&mut **tx` of a transaction both provide. The current viewer comes from
//! [`vesper_core::pageview`], as Go reads it from the context.

pub mod blocks;
pub mod index;
pub mod parse;
pub mod resolve;

pub use blocks::blocks;
pub use index::{SOURCE_ARTIFACT, Source, index, resolve_pending};
pub use parse::{Ref, parse, parse_ref, rewrite_refs, slug, trim_kind_prefix};
pub use resolve::{
    KIND_AGENT, KIND_ARTIFACT, KIND_SECTION, KIND_UNRESOLVED, Target, agent_target,
    artifact_target, find_note_by_alias, get_note_by_path, normalize_path, note_href, resolve,
    title_of,
};
