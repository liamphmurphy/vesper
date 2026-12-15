//! Portable Goal mode presentation helpers, formatting, thread iteration grouping,
//! composer pill state, banner summary, and budget utilization gauges.

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct GlComposerPillInput {
    pub has_active_goal: bool,
    pub goal_status: String,
    pub criteria_met: i32,
    pub criteria_total: i32,
    pub has_pending_proposal: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct GlComposerPillState {
    pub label: String,
    pub active: bool,
    pub has_suggestion_dot: bool,
    pub tone: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GlBannerInput {
    pub status: String,
    pub title: String,
    pub current_iteration: i32,
    pub max_iterations: i32,
    pub criteria_met: i32,
    pub criteria_total: i32,
    pub tokens_used: i64,
    pub max_tokens: i64,
    pub spend_usd: f64,
    pub max_spend_usd: f64,
    pub elapsed_wall_sec: i32,
    pub max_wall_clock_sec: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct GlBannerModel {
    pub status_label: String,
    pub status_tone: String,
    pub criteria_label: String,
    pub tokens_label: String,
    pub spend_label: String,
    pub wall_label: String,
    pub can_pause: bool,
    pub can_resume: bool,
    pub is_active: bool,
    pub is_terminal: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct GlIterationSummaryInput {
    pub id: String,
    pub iteration_num: i32,
    pub verdict_status: String,
    pub criteria_met_count: i32,
    pub criteria_total_count: i32,
    pub files_changed_count: i32,
    pub total_tokens: i64,
    pub duration_sec: i32,
    pub checkpoint_note: String,
    pub integrity_flag_count: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct GlThreadIterationEntry {
    pub id: String,
    pub iteration_num: i32,
    pub title: String,
    pub subtitle: String,
    pub badge: String,
    pub tone: String,
    pub has_integrity_warning: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct GlThreadIterationSection {
    pub grouped_older_label: Option<String>,
    pub grouped_older_entries: Vec<GlThreadIterationEntry>,
    pub recent_collapsed_entries: Vec<GlThreadIterationEntry>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GlBudgetInput {
    pub current_iteration: i32,
    pub max_iterations: i32,
    pub tokens_used: i64,
    pub max_tokens: i64,
    pub spend_usd: f64,
    pub max_spend_usd: f64,
    pub elapsed_wall_sec: i32,
    pub max_wall_clock_sec: i32,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GlBudgetGauge {
    pub id: String,
    pub label: String,
    pub used_label: String,
    pub limit_label: String,
    pub fraction: f64,
    pub tone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct GlInspectorBadge {
    pub text: Option<String>,
    pub tone: String,
    pub busy: bool,
}

#[uniffi::export]
pub fn gl_format_tokens(tokens: i64) -> String {
    let n = tokens.max(0);
    if n >= 1_000_000 {
        let millions = n as f64 / 1_000_000.0;
        if (millions - millions.round()).abs() < 0.05 {
            format!("{}M", millions.round() as i64)
        } else {
            format!("{millions:.1}M")
        }
    } else if n >= 1_000 {
        let thousands = n as f64 / 1_000.0;
        if thousands >= 100.0 || (thousands - thousands.round()).abs() < 0.05 {
            format!("{}k", thousands.round() as i64)
        } else {
            format!("{thousands:.1}k")
        }
    } else {
        n.to_string()
    }
}

#[uniffi::export]
pub fn gl_format_spend(usd: f64) -> String {
    let clamped = if usd.is_finite() { usd.max(0.0) } else { 0.0 };
    if clamped >= 10.0 && (clamped - clamped.round()).abs() < 0.005 {
        format!("${}", clamped.round() as i64)
    } else {
        format!("${clamped:.2}")
    }
}

#[uniffi::export]
pub fn gl_format_duration(secs: i64) -> String {
    let s = secs.max(0);
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        let m = s / 60;
        let rem = s % 60;
        if rem == 0 {
            format!("{m}m")
        } else {
            format!("{m}m {rem}s")
        }
    } else {
        let h = s / 3600;
        let m = (s % 3600) / 60;
        if m == 0 {
            format!("{h}h")
        } else {
            format!("{h}h {m}m")
        }
    }
}

#[uniffi::export]
pub fn gl_countdown_label(remaining_secs: i64) -> String {
    let s = remaining_secs.max(0);
    if s == 0 {
        "Continuing now…".to_string()
    } else {
        format!("Continuing in {s}s")
    }
}

#[uniffi::export]
pub fn gl_is_active_status(status: String) -> bool {
    matches!(
        status.as_str(),
        "running_worker"
            | "running_verifier"
            | "verdict_countdown"
            | "awaiting_approval"
            | "paused_needs_you"
    )
}

#[uniffi::export]
pub fn gl_composer_pill_state(input: GlComposerPillInput) -> GlComposerPillState {
    if input.has_active_goal {
        let (label, tone) = match input.goal_status.as_str() {
            "paused_needs_you" | "awaiting_approval" => ("Goal · Needs you".to_string(), "warning"),
            "running_verifier" => (
                if input.criteria_total > 0 {
                    format!(
                        "Verifying · {}/{}",
                        input.criteria_met, input.criteria_total
                    )
                } else {
                    "Verifying".to_string()
                },
                "accent",
            ),
            "verdict_countdown" => (
                if input.criteria_total > 0 {
                    format!("Goal · {}/{}", input.criteria_met, input.criteria_total)
                } else {
                    "Goal · Continuing".to_string()
                },
                "accent",
            ),
            _ => (
                if input.criteria_total > 0 {
                    format!("Goal · {}/{}", input.criteria_met, input.criteria_total)
                } else {
                    "Goal · Active".to_string()
                },
                "accent",
            ),
        };
        return GlComposerPillState {
            label,
            active: true,
            has_suggestion_dot: false,
            tone: tone.to_string(),
        };
    }
    if input.goal_status == "done" {
        return GlComposerPillState {
            label: "Goal".to_string(),
            active: false,
            has_suggestion_dot: input.has_pending_proposal,
            tone: "neutral".to_string(),
        };
    }
    GlComposerPillState {
        label: "Goal".to_string(),
        active: false,
        has_suggestion_dot: input.has_pending_proposal,
        tone: "neutral".to_string(),
    }
}

#[uniffi::export]
pub fn gl_build_banner(input: GlBannerInput) -> GlBannerModel {
    let iter = input.current_iteration.max(1);
    let max_iter = input.max_iterations.max(1);
    let (status_label, status_tone, can_pause, can_resume, is_active, is_terminal) =
        match input.status.as_str() {
            "running_worker" => (
                format!("Working · Iter {iter}/{max_iter}"),
                "accent",
                true,
                false,
                true,
                false,
            ),
            "running_verifier" => (
                format!("Verifying · Iter {iter}/{max_iter}"),
                "accent",
                true,
                false,
                true,
                false,
            ),
            "verdict_countdown" => (
                format!("Auto-continuing · Iter {iter}/{max_iter}"),
                "accent",
                true,
                false,
                true,
                false,
            ),
            "awaiting_approval" => (
                format!("Awaiting approval · Iter {iter}/{max_iter}"),
                "warning",
                false,
                true,
                true,
                false,
            ),
            "paused_needs_you" => (
                "Paused · Needs you".to_string(),
                "warning",
                false,
                true,
                true,
                false,
            ),
            "done" => (
                format!("Done · {iter} iter{}", if iter == 1 { "" } else { "s" }),
                "success",
                false,
                false,
                false,
                true,
            ),
            "stopped" => ("Stopped".to_string(), "neutral", false, false, false, true),
            other => (other.to_string(), "neutral", false, false, false, false),
        };

    GlBannerModel {
        status_label,
        status_tone: status_tone.to_string(),
        criteria_label: format!("{}/{} met", input.criteria_met, input.criteria_total),
        tokens_label: format!(
            "{} / {}",
            gl_format_tokens(input.tokens_used),
            gl_format_tokens(input.max_tokens)
        ),
        spend_label: format!(
            "{} / {}",
            gl_format_spend(input.spend_usd),
            gl_format_spend(input.max_spend_usd)
        ),
        wall_label: format!(
            "{} / {}",
            gl_format_duration(i64::from(input.elapsed_wall_sec)),
            gl_format_duration(i64::from(input.max_wall_clock_sec))
        ),
        can_pause,
        can_resume,
        is_active,
        is_terminal,
    }
}

fn format_iteration_entry(it: &GlIterationSummaryInput) -> GlThreadIterationEntry {
    let title = if it.checkpoint_note.trim().is_empty() {
        format!("Iteration {}", it.iteration_num)
    } else {
        format!(
            "Iteration {} · {}",
            it.iteration_num,
            it.checkpoint_note.trim()
        )
    };
    let mut parts = Vec::new();
    if it.files_changed_count > 0 {
        parts.push(format!(
            "{} file{}",
            it.files_changed_count,
            if it.files_changed_count == 1 { "" } else { "s" }
        ));
    }
    if it.total_tokens > 0 {
        parts.push(format!("{} tok", gl_format_tokens(it.total_tokens)));
    }
    if it.duration_sec > 0 {
        parts.push(gl_format_duration(i64::from(it.duration_sec)));
    }
    let subtitle = parts.join(" · ");
    let (badge, tone) = match it.verdict_status.as_str() {
        "met" => (
            format!("{}/{} met", it.criteria_met_count, it.criteria_total_count),
            "success",
        ),
        "blocked" => ("Blocked".to_string(), "warning"),
        "not_met" => (
            format!("{}/{} met", it.criteria_met_count, it.criteria_total_count),
            "neutral",
        ),
        _ => ("In progress".to_string(), "accent"),
    };
    GlThreadIterationEntry {
        id: it.id.clone(),
        iteration_num: it.iteration_num,
        title,
        subtitle,
        badge,
        tone: tone.to_string(),
        has_integrity_warning: it.integrity_flag_count > 0,
    }
}

/// Groups completed prior iterations for the chat thread: keeps the most recent 2 collapsed
/// iterations directly visible and rolls older iterations into one expandable group once there
/// are 4 or more completed prior iterations.
#[uniffi::export]
pub fn gl_group_past_iterations(
    iterations: Vec<GlIterationSummaryInput>,
    active_iteration_num: i32,
) -> GlThreadIterationSection {
    let past: Vec<GlThreadIterationEntry> = iterations
        .iter()
        .filter(|it| it.iteration_num < active_iteration_num)
        .map(format_iteration_entry)
        .collect();
    if past.len() < 4 {
        return GlThreadIterationSection {
            grouped_older_label: None,
            grouped_older_entries: Vec::new(),
            recent_collapsed_entries: past,
        };
    }
    let split_at = past.len().saturating_sub(2);
    let older = past[..split_at].to_vec();
    let recent = past[split_at..].to_vec();
    let first_num = older.first().map(|e| e.iteration_num).unwrap_or(1);
    let last_num = older.last().map(|e| e.iteration_num).unwrap_or(first_num);
    let label = format!(
        "Iterations {first_num}–{last_num} ({} earlier passes)",
        older.len()
    );
    GlThreadIterationSection {
        grouped_older_label: Some(label),
        grouped_older_entries: older,
        recent_collapsed_entries: recent,
    }
}

fn gauge_tone(fraction: f64) -> String {
    if fraction >= 0.95 {
        "danger".to_string()
    } else if fraction >= 0.75 {
        "warning".to_string()
    } else {
        "neutral".to_string()
    }
}

fn safe_fraction(used: f64, limit: f64) -> f64 {
    if !used.is_finite() || !limit.is_finite() || limit <= 0.0 {
        return 0.0;
    }
    (used / limit).clamp(0.0, 1.0)
}

#[uniffi::export]
pub fn gl_build_budget_gauges(input: GlBudgetInput) -> Vec<GlBudgetGauge> {
    let iter_frac = safe_fraction(
        f64::from(input.current_iteration.max(0)),
        f64::from(input.max_iterations.max(1)),
    );
    let tok_frac = safe_fraction(
        input.tokens_used.max(0) as f64,
        input.max_tokens.max(1) as f64,
    );
    let spend_frac = safe_fraction(input.spend_usd.max(0.0), input.max_spend_usd.max(0.01));
    let wall_frac = safe_fraction(
        f64::from(input.elapsed_wall_sec.max(0)),
        f64::from(input.max_wall_clock_sec.max(1)),
    );
    vec![
        GlBudgetGauge {
            id: "iterations".to_string(),
            label: "Iterations".to_string(),
            used_label: input.current_iteration.max(0).to_string(),
            limit_label: input.max_iterations.max(1).to_string(),
            fraction: iter_frac,
            tone: gauge_tone(iter_frac),
        },
        GlBudgetGauge {
            id: "tokens".to_string(),
            label: "Tokens".to_string(),
            used_label: gl_format_tokens(input.tokens_used),
            limit_label: gl_format_tokens(input.max_tokens),
            fraction: tok_frac,
            tone: gauge_tone(tok_frac),
        },
        GlBudgetGauge {
            id: "spend".to_string(),
            label: "Spend".to_string(),
            used_label: gl_format_spend(input.spend_usd),
            limit_label: gl_format_spend(input.max_spend_usd),
            fraction: spend_frac,
            tone: gauge_tone(spend_frac),
        },
        GlBudgetGauge {
            id: "wall_clock".to_string(),
            label: "Wall clock".to_string(),
            used_label: gl_format_duration(i64::from(input.elapsed_wall_sec)),
            limit_label: gl_format_duration(i64::from(input.max_wall_clock_sec)),
            fraction: wall_frac,
            tone: gauge_tone(wall_frac),
        },
    ]
}

#[uniffi::export]
pub fn gl_inspector_badge(
    status: String,
    criteria_met: i32,
    criteria_total: i32,
) -> GlInspectorBadge {
    let busy = matches!(status.as_str(), "running_worker" | "running_verifier");
    match status.as_str() {
        "paused_needs_you" | "awaiting_approval" => GlInspectorBadge {
            text: Some("!".to_string()),
            tone: "warning".to_string(),
            busy: false,
        },
        "done" => GlInspectorBadge {
            text: Some(format!("{criteria_met}/{criteria_total}")),
            tone: "success".to_string(),
            busy: false,
        },
        _ => GlInspectorBadge {
            text: if criteria_total > 0 {
                Some(format!("{criteria_met}/{criteria_total}"))
            } else {
                None
            },
            tone: "neutral".to_string(),
            busy,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_tokens_spend_and_duration_cleanly() {
        assert_eq!(gl_format_tokens(0), "0");
        assert_eq!(gl_format_tokens(850), "850");
        assert_eq!(gl_format_tokens(1_250), "1.2k");
        assert_eq!(gl_format_tokens(310_000), "310k");
        assert_eq!(gl_format_tokens(4_000_000), "4M");
        assert_eq!(gl_format_tokens(1_500_000), "1.5M");

        assert_eq!(gl_format_spend(0.0), "$0.00");
        assert_eq!(gl_format_spend(1.84), "$1.84");
        assert_eq!(gl_format_spend(25.0), "$25");

        assert_eq!(gl_format_duration(42), "42s");
        assert_eq!(gl_format_duration(120), "2m");
        assert_eq!(gl_format_duration(754), "12m 34s");
        assert_eq!(gl_format_duration(21600), "6h");
        assert_eq!(gl_format_duration(3725), "1h 2m");
    }

    #[test]
    fn composer_pill_reflects_active_paused_and_proposal_dot() {
        let idle_with_prop = gl_composer_pill_state(GlComposerPillInput {
            has_active_goal: false,
            goal_status: String::new(),
            criteria_met: 0,
            criteria_total: 0,
            has_pending_proposal: true,
        });
        assert_eq!(idle_with_prop.label, "Goal");
        assert!(!idle_with_prop.active);
        assert!(idle_with_prop.has_suggestion_dot);

        let working = gl_composer_pill_state(GlComposerPillInput {
            has_active_goal: true,
            goal_status: "running_worker".to_string(),
            criteria_met: 3,
            criteria_total: 5,
            has_pending_proposal: false,
        });
        assert_eq!(working.label, "Goal · 3/5");
        assert!(working.active);
        assert_eq!(working.tone, "accent");

        let paused = gl_composer_pill_state(GlComposerPillInput {
            has_active_goal: true,
            goal_status: "paused_needs_you".to_string(),
            criteria_met: 2,
            criteria_total: 5,
            has_pending_proposal: false,
        });
        assert_eq!(paused.label, "Goal · Needs you");
        assert_eq!(paused.tone, "warning");
    }

    #[test]
    fn groups_older_iterations_once_four_or_more_past() {
        let mk = |n: i32| GlIterationSummaryInput {
            id: format!("i{n}"),
            iteration_num: n,
            verdict_status: "not_met".to_string(),
            criteria_met_count: n.min(4),
            criteria_total_count: 5,
            files_changed_count: 2,
            total_tokens: 45_000,
            duration_sec: 120,
            checkpoint_note: format!("Step {n}"),
            integrity_flag_count: 0,
        };
        let short = gl_group_past_iterations(vec![mk(1), mk(2), mk(3)], 4);
        assert!(short.grouped_older_label.is_none());
        assert_eq!(short.recent_collapsed_entries.len(), 3);

        let long = gl_group_past_iterations(vec![mk(1), mk(2), mk(3), mk(4), mk(5)], 5);
        assert_eq!(
            long.grouped_older_label.as_deref(),
            Some("Iterations 1–2 (2 earlier passes)")
        );
        assert_eq!(long.grouped_older_entries.len(), 2);
        assert_eq!(long.recent_collapsed_entries.len(), 2);
    }

    #[test]
    fn budget_gauges_compute_warning_and_danger_tones() {
        let gauges = gl_build_budget_gauges(GlBudgetInput {
            current_iteration: 8,
            max_iterations: 8,
            tokens_used: 3_200_000,
            max_tokens: 4_000_000,
            spend_usd: 5.0,
            max_spend_usd: 25.0,
            elapsed_wall_sec: 1800,
            max_wall_clock_sec: 21600,
        });
        assert_eq!(gauges[0].tone, "danger");
        assert_eq!(gauges[1].tone, "warning");
        assert_eq!(gauges[2].tone, "neutral");
        assert_eq!(gauges[3].tone, "neutral");
    }
}
