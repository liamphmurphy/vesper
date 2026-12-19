//! One PR gate card follows a turn from its self-check to the stored push report.
//! Build the comparison on input changes, never while painting the transcript.
use super::*;
use std::cell::Cell;
use vesper_client_chat::chat::pr_gate_pipeline::{
    CcChatPrGatePipeline as Pipeline, CcChatPrGateReportInput, CcChatPrGateTone as Tone,
    cc_chat_pr_gate_pipeline_from_live, cc_chat_pr_gate_pipeline_from_report,
};
use vesper_client_store::turn_activity::{
    TaPrGateCheck as Check, TaPrGateCheckStatus as Status, TaPrGateLiveState as Snapshot,
    fold::parse_pr_gate_live,
};

#[cfg(test)]
mod tests;
mod view;

pub(super) struct Gate {
    current: Snapshot,
    original: Option<Snapshot>,
    pub pipeline: Pipeline,
    push: Option<String>,
    warning: Option<&'static str>,
    hold: Rc<Cell<bool>>,
}

impl Gate {
    pub fn event(data: Snapshot, prior: Option<Self>) -> Self {
        // An in-flight poll may deliver an earlier snapshot after a streamed
        // update. A persisted finish always wins over ephemeral progress.
        let prior = match prior {
            Some(old)
                if data.phase != "finished"
                    && old.current.phase == "progress"
                    && data.updated_at < old.current.updated_at =>
            {
                return old;
            }
            other => other,
        };
        if data.is_staging() {
            let original = prior
                .filter(|p| {
                    p.current.branch == data.branch && p.current.repository == data.repository
                })
                .and_then(Self::into_original);
            return Self::staging(data, original, &Value::Null);
        }
        Self {
            pipeline: cc_chat_pr_gate_pipeline_from_live(data.clone()),
            current: data,
            original: None,
            push: None,
            warning: None,
            hold: Rc::default(),
        }
    }

    fn into_original(self) -> Option<Snapshot> {
        if self.current.is_staging() {
            self.original
        } else {
            Some(self.current)
        }
    }

    fn staging(mut data: Snapshot, original: Option<Snapshot>, request: &Value) -> Self {
        let report = &request["gate_report"];
        let push = request["state"].as_str().map(str::to_owned);
        data.stage = Some("staging".into());
        let skipped = report["gates_skipped"] == true;
        let warning = if skipped && report["workflows_modified"] == true {
            Some("Workflows changed · Gates skipped")
        } else if skipped {
            Some("Gates skipped by request")
        } else if report["workflows_modified"] == true {
            Some("Workflow files changed")
        } else if report["require_override"] == true {
            Some("Review required")
        } else {
            None
        };
        let input = CcChatPrGateReportInput {
            status: Status::from_raw(&data.status),
            duration_ms: data.duration_ms,
            passed_count: data.passed_count,
            failed_count: data.failed_count,
            skipped_count: data.skipped_count,
            running_count: data.running_count,
            total_count: data.total_count,
            gates_skipped: skipped,
            reuse_miss_reason: report["reuse_miss_reason"].as_str().map(str::to_owned),
            verdict: data.verdict.clone(),
            error_count: data.error_count,
            deferred_count: data.deferred_count,
            checks: data.checks.clone(),
            self_check: None,
        };
        let pipeline = cc_chat_pr_gate_pipeline_from_report(input, push.clone(), original.clone());
        Self {
            current: data,
            original,
            pipeline,
            push,
            warning,
            hold: Rc::default(),
        }
    }

    fn report(request: &Value) -> Option<Self> {
        let report = &request["gate_report"];
        let mut data = parse_pr_gate_live(report.as_object()?, 0.)?;
        if data.status != "running" {
            data.phase = "finished".into();
        }
        data.repository = data
            .repository
            .or_else(|| request["repository"].as_str().map(str::to_owned));
        data.branch = data
            .branch
            .or_else(|| request["branch"].as_str().map(str::to_owned));
        data.head_sha = data
            .head_sha
            .or_else(|| request["head_sha"].as_str().map(str::to_owned));
        let original = report["self_check"]
            .as_object()
            .and_then(|o| parse_pr_gate_live(o, 0.));
        Some(Self::staging(data, original, request))
    }

    pub fn running(&self) -> bool {
        !matches!(self.push.as_deref(), Some("failed" | "declined")) && self.current.is_running()
            || matches!(self.push.as_deref(), Some("staging" | "pushing"))
    }

    fn verdict(&self) -> (Tone, String) {
        let data = &self.current;
        let p = &self.pipeline;
        if p.is_inconclusive {
            return (Tone::Warning, "Inconclusive".into());
        }
        if p.code_failed_count > 0 {
            return (Tone::Failed, format!("{} failed", p.code_failed_count));
        }
        if data.status == "failed" || data.verdict.as_deref() == Some("failed") {
            return (Tone::Failed, "Failed".into());
        }
        if self.push.as_deref() == Some("failed") {
            return (Tone::Failed, "Push failed".into());
        }
        if let Some(reason) = self.warning {
            return (Tone::Warning, reason.into());
        }
        if data.config_modified {
            return (Tone::Warning, "Gate config changed".into());
        }
        if data.status == "skipped" {
            return (Tone::Warning, "Skipped".into());
        }
        let counts = format!("{} of {} passed", data.passed_count, data.total_count);
        if self.running() {
            return (
                Tone::Running,
                if data.is_running() {
                    counts
                } else if self.push.as_deref() == Some("pushing") {
                    "Pushing…".into()
                } else {
                    "Staging…".into()
                },
            );
        }
        if data.status != "passed" {
            return (Tone::Pending, "Pending".into());
        }
        (Tone::Passed, counts)
    }

    // Only hold a success that was actually seen running. Historical receipts
    // start folded and repeated snapshots mustn't restart the delay.
    pub fn hold_success(&mut self, scroll: &history::History, cx: &mut Context<Workspace>) {
        if self.verdict().0 != Tone::Passed {
            return;
        }
        let hold = self.hold.clone();
        hold.set(true);
        let scroll = scroll.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(900))
                .await;
            let _ = this.update(cx, |_, cx| {
                hold.set(false);
                scroll.invalidate();
                cx.notify();
            });
        })
        .detach();
    }
}

impl Activity {
    // The server does not assign sequence numbers to progress frames. Keep
    // them out of the persisted run cursor and bind only to the active turn.
    pub(in crate::shell) fn gate_progress(&mut self, id: &str, progress: Snapshot) -> bool {
        if self.live.as_deref() != Some(id) {
            return false;
        }
        let Some(run) = self.runs.get_mut(id) else {
            return false;
        };
        let Some(seq) = run.active else { return false };
        let cards = run.cards.entry(seq).or_default();
        if let Some(g) = &cards.gate
            && (g.current.updated_at >= progress.updated_at
                || (g.current.phase == "finished"
                    && g.current.is_staging() == progress.is_staging()))
        {
            return false;
        }
        cards.gate = Some(Gate::event(progress, cards.gate.take()));
        true
    }

    pub(in crate::shell) fn update_gate_reports(
        &mut self,
        requests: &[Value],
        scroll: &history::History,
        cx: &mut Context<Workspace>,
    ) {
        let prior = std::mem::take(&mut self.reports);
        for req in requests {
            let Some(message) = req["message_id"].as_str().filter(|s| !s.is_empty()) else {
                continue;
            };
            let Some(mut gate) = Gate::report(req) else {
                continue;
            };
            if let Some(previous) = prior.get(message).and_then(|rows| {
                rows.iter().find(|g| {
                    g.current.branch == gate.current.branch
                        && g.current.repository == gate.current.repository
                })
            }) {
                if previous.running() {
                    gate.hold_success(scroll, cx)
                } else if !gate.running() {
                    gate.hold = previous.hold.clone()
                }
            }
            self.reports.entry(message.into()).or_default().push(gate);
        }
    }
}

impl Workspace {
    pub(super) fn gate_views(
        &self,
        i: usize,
        run: &str,
        seq: u64,
        message: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Vec<Div> {
        let activity = &self.pages[i].activity;
        let event = activity
            .runs
            .get(run)
            .and_then(|r| r.cards.get(&seq))
            .and_then(|c| c.gate.as_ref());
        let reports = message
            .and_then(|id| activity.reports.get(id))
            .map_or(&[][..], Vec::as_slice);
        let fallback = event.filter(|g| {
            !reports.iter().any(|r| {
                r.current.branch == g.current.branch
                    && (r.current.repository.is_none()
                        || g.current.repository.is_none()
                        || r.current.repository == g.current.repository)
            })
        });
        let still = self.hub.appearance.still || cx.reduce_motion();
        reports
            .iter()
            .chain(fallback)
            // A failed staging request can retain its initial running report.
            // It suppresses stale live events, but the failure card replaces it.
            .filter(|g| {
                !(matches!(g.push.as_deref(), Some("failed" | "declined"))
                    && g.current.is_running())
            })
            .map(|g| {
                let key = format!(
                    "gates-{run}-{seq}-{:?}-{:?}",
                    g.current.repository, g.current.branch
                );
                view::Card::new(g, i, key, activity, still).render(cx)
            })
            .collect()
    }
}

impl Gate {
    fn quick(&self, c: &Check) -> bool {
        self.pipeline.fast_passed_count > 0
            && c.tier == 1
            && c.status == Status::Passed
            && !c.is_environment_error()
            && !c.is_deferred_to_ci()
    }

    fn quick_id(&self, id: &str) -> bool {
        self.current
            .checks
            .iter()
            .any(|c| c.id == id && self.quick(c))
    }

    fn progress(&self) -> f32 {
        let fraction = self
            .current
            .checks
            .iter()
            .map(|c| match c.status {
                Status::Pending => 0.,
                Status::Running => match (c.progress_done, c.progress_total) {
                    (Some(n), Some(m)) if m > 0 => (n as f32 / m as f32).clamp(0., 1.),
                    _ => 0.,
                },
                _ => 1.,
            })
            .sum::<f32>();
        fraction / self.current.checks.len().max(1) as f32
    }
}

fn details(check: &Check) -> String {
    let mut lines = Vec::new();
    if let Some(cmd) = &check.command {
        lines.push(format!("$ {cmd}"))
    }
    for value in [
        &check.summary,
        &check.cause_code,
        &check.progress_label,
        &check.active_detail,
        &check.detail,
    ]
    .into_iter()
    .flatten()
    {
        if !value.trim().is_empty() && !lines.contains(value) {
            lines.push(value.clone())
        }
    }
    if check.progress_label.is_none()
        && let (Some(n), Some(total)) = (check.progress_done, check.progress_total)
    {
        lines.push(format!("{n} / {total}"))
    }
    if let Some(summary) = check.compact_subcommand_breakdown() {
        lines.push(summary)
    }
    lines.extend(check.tail_lines.iter().rev().take(5).rev().cloned());
    if lines.is_empty() {
        lines.push(if check.reused {
            "Reused cached result".into()
        } else {
            check.status.raw_value()
        })
    }
    let output = lines.join("\n");
    output
        .lines()
        .rev()
        .take(10)
        .map(|s| s.chars().take(240).collect::<String>())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n")
}
