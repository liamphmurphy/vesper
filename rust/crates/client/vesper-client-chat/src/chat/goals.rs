//! Portable Goal mode presentation helpers, formatting, thread iteration grouping,
//! composer pill state, banner summary, and budget utilization gauges.

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct GlInspectorBadge {
    pub text: Option<String>,
    pub tone: String,
    pub busy: bool,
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
