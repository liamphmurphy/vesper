//! In-turn subagents: explorer and helper jobs a turn queues with run_subagent(s), run beside it in
//! the same workspace.

use uuid::Uuid;
use vesper_harness::core::Usage;

use super::runner::usd_micros;
use super::runner_lifecycle::Runner;
use crate::store::runs as qs;

impl Runner {
    /// Adds a subagent's usage to its run's totals.
    pub async fn record_subagent_usage(&self, run_id: Uuid, usage: &Usage, calls: i32) {
        if *usage == Usage::default() && calls == 0 {
            return;
        }
        let p = qs::AddRunUsageParams {
            id: run_id,
            tool_calls: calls,
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cost_usd_micros: usd_micros(usage.cost_usd),
            cost_source: (!usage.cost_source.is_empty()).then(|| usage.cost_source.clone()),
        };
        if let Err(err) = qs::add_run_usage(&self.pool, &p).await {
            tracing::warn!(run = %run_id, %err, "record subagent usage");
        }
    }
}
