//! Plan mode in the transcript: which replies came from a Plan turn.
use super::row::PlanMark;
use super::*;

impl Document {
    /// How reply `n`'s name line marks its Plan turn; `None` for any other
    /// message. The server records the mode each turn ran in, so this holds
    /// after the chat leaves Plan mode.
    pub(super) fn plan_mark(&self, n: usize) -> Option<PlanMark> {
        let meta = self.meta.get(n)?;
        (meta["role"] == "assistant" && meta["plan_mode"] == true).then_some(PlanMark::Plan)
    }

    /// The mark on the reply being written: its turn runs in the chat's
    /// current mode.
    pub(super) fn live_plan_mark(&self) -> Option<PlanMark> {
        (self.execution["plan_mode"] == true).then_some(PlanMark::Plan)
    }
}
