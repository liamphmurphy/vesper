//! Mail triage. Stub until `server/internal/runner/mail_triage.go` is ported in
//! a later Phase 1c commit; the runner core calls it through these methods (see
//! `runner.rs`).

use chrono::{DateTime, Utc};

use super::execution::Ctx;
use super::runner_lifecycle::Runner;

impl Runner {
    /// Ported with mail_triage.go in a later Phase 1c commit.
    pub async fn process_mail_triage(&self, _ctx: &Ctx, _now: DateTime<Utc>) {}
}
