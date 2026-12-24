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
}
