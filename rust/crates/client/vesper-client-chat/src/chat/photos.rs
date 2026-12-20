//! The chat photo plan. The decisions live in `vesper_proto::photos` so the
//! server's photo pass and this client fallback can never disagree.
pub use vesper_proto::photos::{Plan, Seen, visual_fence};
