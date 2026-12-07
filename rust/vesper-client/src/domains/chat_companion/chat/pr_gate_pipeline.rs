//! Unified 2/3-stage PR quality gates pipeline view model (`PRGatePipeline.swift`).

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatPrGateTone {
    Pending,
    Running,
    Passed,
    Failed,
    Warning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatPrGateCheckStatus {
    Pending,
    Running,
    Passed,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPrGateStage {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub tone: CcChatPrGateTone,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPrGateCell {
    pub status: CcChatPrGateCheckStatus,
    pub label: String,
    pub reused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPrGateRow {
    pub id: String,
    pub name: String,
    pub self_check: Option<CcChatPrGateCell>,
    pub staging: Option<CcChatPrGateCell>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPrGatePipeline {
    pub stages: Vec<CcChatPrGateStage>,
    pub rows: Vec<CcChatPrGateRow>,
    pub has_self_check: bool,
    pub miss_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPrGateCheckInput {
    pub id: String,
    pub name: String,
    pub tier: i64,
    pub status: CcChatPrGateCheckStatus,
    pub duration_ms: Option<i64>,
    pub reused: bool,
    pub progress_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPrGateLiveStateInput {
    pub is_running: bool,
    pub duration_ms: Option<i64>,
    pub passed_count: i64,
    pub failed_count: i64,
    pub completed_count: i64,
    pub total_count: i64,
    pub checks: Vec<CcChatPrGateCheckInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPrGateSelfCheckGateInput {
    pub id: String,
    pub status: CcChatPrGateCheckStatus,
    pub duration_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPrGateSelfCheckInput {
    pub status: CcChatPrGateCheckStatus,
    pub passed_count: i64,
    pub total_count: i64,
    pub duration_ms: Option<i64>,
    pub checks: Vec<CcChatPrGateSelfCheckGateInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPrGateReportInput {
    pub status: CcChatPrGateCheckStatus,
    pub duration_ms: Option<i64>,
    pub passed_count: i64,
    pub failed_count: i64,
    pub skipped_count: i64,
    pub running_count: i64,
    pub total_count: i64,
    pub gates_skipped: bool,
    pub reuse_miss_reason: Option<String>,
    pub checks: Vec<CcChatPrGateCheckInput>,
    pub self_check: Option<CcChatPrGateSelfCheckInput>,
}

#[uniffi::export]
pub fn cc_chat_pr_gate_pipeline_from_live(
    live: CcChatPrGateLiveStateInput,
) -> CcChatPrGatePipeline {
    let stages = vec![
        live_self_check_stage(&live),
        CcChatPrGateStage {
            id: "staging".into(),
            title: "2 · Staging confirm".into(),
            detail: if live.failed_count > 0 {
                "fix failed gates first".into()
            } else {
                "after self-check".into()
            },
            tone: CcChatPrGateTone::Pending,
        },
        CcChatPrGateStage {
            id: "push".into(),
            title: "3 · Push".into(),
            detail: "after staging".into(),
            tone: CcChatPrGateTone::Pending,
        },
    ];
    let rows = live
        .checks
        .iter()
        .map(|check| CcChatPrGateRow {
            id: check.id.clone(),
            name: check.name.clone(),
            self_check: Some(live_self_check_cell(check)),
            staging: None,
        })
        .collect();
    CcChatPrGatePipeline {
        stages,
        rows,
        has_self_check: true,
        miss_reason: None,
    }
}

#[uniffi::export]
pub fn cc_chat_pr_gate_pipeline_from_report(
    report: CcChatPrGateReportInput,
    push_state_raw: Option<String>,
    live_self_check: Option<CcChatPrGateLiveStateInput>,
) -> CcChatPrGatePipeline {
    let miss = report
        .reuse_miss_reason
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let staging_running = report.status == CcChatPrGateCheckStatus::Running
        || report.running_count > 0
        || report.checks.iter().any(|c| {
            matches!(
                c.status,
                CcChatPrGateCheckStatus::Running | CcChatPrGateCheckStatus::Pending
            )
        });

    if let Some(ref sc) = report.self_check {
        let stages = vec![
            self_check_stage(sc),
            staging_stage(2, &report, staging_running, miss.as_deref(), true),
            push_stage(3, push_state_raw.as_deref(), report.failed_count > 0),
        ];
        let rows = report
            .checks
            .iter()
            .map(|check| {
                let gate = sc.checks.iter().find(|g| g.id == check.id);
                CcChatPrGateRow {
                    id: check.id.clone(),
                    name: check.name.clone(),
                    self_check: gate.map(self_check_cell),
                    staging: Some(staging_cell(
                        check,
                        gate.map(|g| g.status == CcChatPrGateCheckStatus::Passed)
                            .unwrap_or(false),
                    )),
                }
            })
            .collect();
        return CcChatPrGatePipeline {
            stages,
            rows,
            has_self_check: true,
            miss_reason: miss,
        };
    }

    if let Some(ref live) = live_self_check {
        let stages = vec![
            live_self_check_stage(live),
            staging_stage(2, &report, staging_running, miss.as_deref(), true),
            push_stage(3, push_state_raw.as_deref(), report.failed_count > 0),
        ];
        let rows = report
            .checks
            .iter()
            .map(|check| {
                let live_gate = live.checks.iter().find(|g| g.id == check.id);
                CcChatPrGateRow {
                    id: check.id.clone(),
                    name: check.name.clone(),
                    self_check: live_gate.map(live_self_check_cell),
                    staging: Some(staging_cell(
                        check,
                        live_gate
                            .map(|g| g.status == CcChatPrGateCheckStatus::Passed)
                            .unwrap_or(false),
                    )),
                }
            })
            .collect();
        return CcChatPrGatePipeline {
            stages,
            rows,
            has_self_check: true,
            miss_reason: miss,
        };
    }

    let stages = vec![
        staging_stage(1, &report, staging_running, None, false),
        push_stage(2, push_state_raw.as_deref(), report.failed_count > 0),
    ];
    let rows = report
        .checks
        .iter()
        .map(|check| CcChatPrGateRow {
            id: check.id.clone(),
            name: check.name.clone(),
            self_check: None,
            staging: Some(staging_cell(check, false)),
        })
        .collect();
    CcChatPrGatePipeline {
        stages,
        rows,
        has_self_check: false,
        miss_reason: None,
    }
}

#[uniffi::export]
pub fn cc_chat_pr_gate_duration(ms: i64) -> String {
    format_duration(ms)
}

#[uniffi::export]
pub fn cc_chat_pr_gate_short_sha(sha: Option<String>) -> Option<String> {
    let s = sha.filter(|v| !v.is_empty())?;
    Some(s.chars().take(7).collect())
}

fn format_duration(ms: i64) -> String {
    if ms < 1000 {
        return format!("{ms}ms");
    }
    let secs = (ms as f64) / 1000.0;
    if secs < 60.0 {
        return format!("{secs:.1}s");
    }
    let total_secs = secs as i64;
    format!("{}m {}s", total_secs / 60, total_secs % 60)
}

fn status_raw(s: CcChatPrGateCheckStatus) -> &'static str {
    match s {
        CcChatPrGateCheckStatus::Pending => "pending",
        CcChatPrGateCheckStatus::Running => "running",
        CcChatPrGateCheckStatus::Passed => "passed",
        CcChatPrGateCheckStatus::Failed => "failed",
        CcChatPrGateCheckStatus::Skipped => "skipped",
    }
}

fn self_check_stage(s: &CcChatPrGateSelfCheckInput) -> CcChatPrGateStage {
    let mut parts = vec![
        "run_pr_gates".to_string(),
        format!("{}/{}", s.passed_count, s.total_count),
    ];
    if let Some(ms) = s.duration_ms.filter(|&m| m > 0) {
        parts.push(format_duration(ms));
    }
    let tone = match s.status {
        CcChatPrGateCheckStatus::Passed => CcChatPrGateTone::Passed,
        CcChatPrGateCheckStatus::Failed => CcChatPrGateTone::Failed,
        CcChatPrGateCheckStatus::Running => CcChatPrGateTone::Running,
        _ => CcChatPrGateTone::Pending,
    };
    CcChatPrGateStage {
        id: "self_check".into(),
        title: "1 · Self-check".into(),
        detail: parts.join(" · "),
        tone,
    }
}

fn live_self_check_stage(s: &CcChatPrGateLiveStateInput) -> CcChatPrGateStage {
    let total = s.total_count.max(s.checks.len() as i64);
    let done = s.completed_count;
    if s.is_running {
        let active: Vec<&CcChatPrGateCheckInput> = s
            .checks
            .iter()
            .filter(|c| c.status == CcChatPrGateCheckStatus::Running)
            .collect();
        let detail = if active.len() > 1 {
            format!("run_pr_gates · {done}/{total} · {} running", active.len())
        } else if let Some(first) = active.first() {
            if let Some(prog) = first.progress_label.as_deref().filter(|p| !p.is_empty()) {
                format!("{} · {prog}", first.name)
            } else {
                format!("run_pr_gates · {done}/{total} · {}", first.name)
            }
        } else {
            format!("run_pr_gates · {done}/{total}")
        };
        return CcChatPrGateStage {
            id: "self_check".into(),
            title: "1 · Self-check".into(),
            detail,
            tone: CcChatPrGateTone::Running,
        };
    }
    if s.failed_count > 0 {
        let mut parts = vec![
            "run_pr_gates".to_string(),
            format!("{} of {total} failed", s.failed_count),
        ];
        if let Some(ms) = s.duration_ms.filter(|&m| m > 0) {
            parts.push(format_duration(ms));
        }
        return CcChatPrGateStage {
            id: "self_check".into(),
            title: "1 · Self-check".into(),
            detail: parts.join(" · "),
            tone: CcChatPrGateTone::Failed,
        };
    }
    let mut parts = vec![
        "run_pr_gates".to_string(),
        format!("{}/{total}", s.passed_count),
    ];
    if let Some(ms) = s.duration_ms.filter(|&m| m > 0) {
        parts.push(format_duration(ms));
    }
    CcChatPrGateStage {
        id: "self_check".into(),
        title: "1 · Self-check".into(),
        detail: parts.join(" · "),
        tone: CcChatPrGateTone::Passed,
    }
}

fn staging_stage(
    number: i64,
    report: &CcChatPrGateReportInput,
    running: bool,
    miss: Option<&str>,
    has_self_check: bool,
) -> CcChatPrGateStage {
    let total = report.total_count.max(report.checks.len() as i64);
    let done = report.passed_count + report.failed_count + report.skipped_count;
    let base_title = if has_self_check {
        format!("{number} · Staging confirm")
    } else {
        format!("{number} · Staging gates")
    };
    if report.gates_skipped {
        return CcChatPrGateStage {
            id: "staging".into(),
            title: base_title,
            detail: "gates skipped at your request".into(),
            tone: CcChatPrGateTone::Warning,
        };
    }
    if let Some(miss) = miss {
        let tone = if report.failed_count > 0 {
            CcChatPrGateTone::Failed
        } else {
            CcChatPrGateTone::Warning
        };
        let detail = if running {
            format!("{done}/{total} · {miss}")
        } else {
            miss.to_string()
        };
        return CcChatPrGateStage {
            id: "staging".into(),
            title: format!("{number} · Staging re-run"),
            detail,
            tone,
        };
    }
    if running {
        let reused = report.checks.iter().filter(|c| c.reused).count();
        let active: Vec<&CcChatPrGateCheckInput> = report
            .checks
            .iter()
            .filter(|c| c.status == CcChatPrGateCheckStatus::Running)
            .collect();
        let detail = if reused > 0 {
            format!("same commit · {reused} reused so far")
        } else if active.len() > 1 {
            format!("running {} gates · {done}/{total}", active.len())
        } else if let Some(first) = active.first()
            && let Some(prog) = first.progress_label.as_deref().filter(|p| !p.is_empty())
        {
            format!("{} · {prog}", first.name)
        } else if has_self_check {
            format!("confirming the self-check · {done}/{total}")
        } else if let Some(first) = active.first() {
            format!("{} · {done}/{total}", first.name)
        } else {
            format!("verifying · {done}/{total}")
        };
        return CcChatPrGateStage {
            id: "staging".into(),
            title: base_title,
            detail,
            tone: CcChatPrGateTone::Running,
        };
    }
    if report.failed_count > 0 {
        return CcChatPrGateStage {
            id: "staging".into(),
            title: base_title,
            detail: format!("{} of {total} failed", report.failed_count),
            tone: CcChatPrGateTone::Failed,
        };
    }
    let reused = report.checks.iter().filter(|c| c.reused).count();
    let mut parts = if reused > 0 {
        vec!["same commit".to_string(), format!("{reused} reused")]
    } else {
        vec![format!("{}/{total} passed", report.passed_count)]
    };
    if let Some(ms) = report.duration_ms.filter(|&m| m > 0) {
        parts.push(format_duration(ms));
    }
    CcChatPrGateStage {
        id: "staging".into(),
        title: base_title,
        detail: parts.join(" · "),
        tone: CcChatPrGateTone::Passed,
    }
}

fn push_stage(number: i64, push_state_raw: Option<&str>, gates_failed: bool) -> CcChatPrGateStage {
    let make = |detail: &str, tone: CcChatPrGateTone| CcChatPrGateStage {
        id: "push".into(),
        title: format!("{number} · Push"),
        detail: detail.into(),
        tone,
    };
    match push_state_raw {
        Some("pending") => {
            if gates_failed {
                make("blocked by failed gates", CcChatPrGateTone::Failed)
            } else {
                make("waiting for your approval", CcChatPrGateTone::Pending)
            }
        }
        Some("pushing") => make("pushing…", CcChatPrGateTone::Running),
        Some("pushed") => make("pushed", CcChatPrGateTone::Passed),
        Some("declined") => make("declined", CcChatPrGateTone::Pending),
        Some("failed") => make("push failed", CcChatPrGateTone::Failed),
        _ => make("after staging", CcChatPrGateTone::Pending),
    }
}

fn self_check_cell(g: &CcChatPrGateSelfCheckGateInput) -> CcChatPrGateCell {
    let label = match g.status {
        CcChatPrGateCheckStatus::Passed | CcChatPrGateCheckStatus::Failed => g
            .duration_ms
            .map(format_duration)
            .unwrap_or_else(|| status_raw(g.status).into()),
        _ => status_raw(g.status).into(),
    };
    CcChatPrGateCell {
        status: g.status,
        label,
        reused: false,
    }
}

fn live_self_check_cell(check: &CcChatPrGateCheckInput) -> CcChatPrGateCell {
    match check.status {
        CcChatPrGateCheckStatus::Running => CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Running,
            label: check
                .progress_label
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("running…")
                .into(),
            reused: false,
        },
        CcChatPrGateCheckStatus::Pending => CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Pending,
            label: "queued".into(),
            reused: false,
        },
        CcChatPrGateCheckStatus::Skipped => CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Skipped,
            label: "skipped".into(),
            reused: false,
        },
        CcChatPrGateCheckStatus::Failed => CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Failed,
            label: check
                .duration_ms
                .map(format_duration)
                .unwrap_or_else(|| "failed".into()),
            reused: false,
        },
        CcChatPrGateCheckStatus::Passed => CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Passed,
            label: check
                .duration_ms
                .map(format_duration)
                .unwrap_or_else(|| "passed".into()),
            reused: false,
        },
    }
}

fn staging_cell(check: &CcChatPrGateCheckInput, self_check_passed: bool) -> CcChatPrGateCell {
    match check.status {
        CcChatPrGateCheckStatus::Running => CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Running,
            label: check
                .progress_label
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("running…")
                .into(),
            reused: false,
        },
        CcChatPrGateCheckStatus::Pending => CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Pending,
            label: "queued".into(),
            reused: false,
        },
        CcChatPrGateCheckStatus::Skipped => CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Skipped,
            label: "skipped".into(),
            reused: false,
        },
        CcChatPrGateCheckStatus::Failed => CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Failed,
            label: "failed".into(),
            reused: false,
        },
        CcChatPrGateCheckStatus::Passed => {
            if check.reused {
                return CcChatPrGateCell {
                    status: CcChatPrGateCheckStatus::Passed,
                    label: "reused".into(),
                    reused: true,
                };
            }
            let ms = check.duration_ms.map(format_duration);
            if check.tier == 1 && self_check_passed {
                return CcChatPrGateCell {
                    status: CcChatPrGateCheckStatus::Passed,
                    label: ms
                        .map(|m| format!("re-checked · {m}"))
                        .unwrap_or_else(|| "re-checked".into()),
                    reused: false,
                };
            }
            CcChatPrGateCell {
                status: CcChatPrGateCheckStatus::Passed,
                label: ms.unwrap_or_else(|| "passed".into()),
                reused: false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_reuse_shows_same_commit_confirmation() {
        let pipeline = cc_chat_pr_gate_pipeline_from_report(
            CcChatPrGateReportInput {
                status: CcChatPrGateCheckStatus::Passed,
                duration_ms: Some(40),
                passed_count: 3,
                failed_count: 0,
                skipped_count: 0,
                running_count: 0,
                total_count: 3,
                gates_skipped: false,
                reuse_miss_reason: None,
                checks: vec![
                    CcChatPrGateCheckInput {
                        id: "pr_contract".into(),
                        name: "PR contract".into(),
                        tier: 1,
                        status: CcChatPrGateCheckStatus::Passed,
                        duration_ms: Some(2),
                        reused: false,
                        progress_label: None,
                    },
                    CcChatPrGateCheckInput {
                        id: "tests".into(),
                        name: "Tests pass".into(),
                        tier: 2,
                        status: CcChatPrGateCheckStatus::Passed,
                        duration_ms: None,
                        reused: true,
                        progress_label: None,
                    },
                ],
                self_check: Some(CcChatPrGateSelfCheckInput {
                    status: CcChatPrGateCheckStatus::Passed,
                    passed_count: 3,
                    total_count: 3,
                    duration_ms: Some(1700),
                    checks: vec![
                        CcChatPrGateSelfCheckGateInput {
                            id: "pr_contract".into(),
                            status: CcChatPrGateCheckStatus::Passed,
                            duration_ms: Some(1),
                        },
                        CcChatPrGateSelfCheckGateInput {
                            id: "tests".into(),
                            status: CcChatPrGateCheckStatus::Passed,
                            duration_ms: Some(1500),
                        },
                    ],
                }),
            },
            Some("pending".into()),
            None,
        );
        assert!(pipeline.has_self_check);
        assert_eq!(pipeline.stages[0].detail, "run_pr_gates · 3/3 · 1.7s");
        assert_eq!(pipeline.stages[1].detail, "same commit · 1 reused · 40ms");
        assert_eq!(
            pipeline.rows[0].staging.as_ref().unwrap().label,
            "re-checked · 2ms"
        );
        assert_eq!(pipeline.rows[1].staging.as_ref().unwrap().label, "reused");
    }
}
