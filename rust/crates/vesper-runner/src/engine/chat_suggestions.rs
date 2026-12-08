//! Conversation starters. Stub until
//! `server/internal/runner/chat_suggestions.go` is ported in a later Phase 1c
//! commit; the runner core calls it through these methods (see `runner.rs`).

use chrono::{DateTime, Utc};

use super::execution::Ctx;
use super::runner_lifecycle::Runner;

impl Runner {
    /// Ported with chat_suggestions.go in a later Phase 1c commit.
    pub async fn refresh_chat_suggestions(&self, _ctx: &Ctx, _now: DateTime<Utc>) {}
}
