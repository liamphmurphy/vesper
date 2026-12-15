//! Tests for `autorag.rs`.

// The recall gets the person's own message, not the turn's scaffolding; its prompt suffix is
// returned and a context_recalled event carries the items.

// Nothing recalled: no suffix and no event.
