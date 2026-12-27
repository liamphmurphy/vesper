//! How a Wisp reads in every shell: its status and lifetime labels, which states count as
//! checking, finished or waiting on the person, the latest verdict's label, and the errand
//! prompt rule. The Mac's Wisps hub and Settings pane and the iPhone companion all call these,
//! so a status the server adds is named once rather than once per screen.

/// Longest errand prompt the server accepts, counted in Unicode scalars.
pub const WP_PROMPT_MAX_SCALARS: usize = 4000;

/// The person-facing name of a Wisp's `status`. A `paused_needs_you` Wisp whose last verdict
/// was `blocked` reads as Blocked: it can't go on until something outside the chat changes.
#[uniffi::export]
pub fn wp_status_label(status: String, last_verdict: Option<String>) -> String {
    match status.as_str() {
        "paused_needs_you" if last_verdict.as_deref() == Some("blocked") => "Blocked",
        "draft" => "Draft",
        "waiting_wake" => "Watching",
        "running_worker" => "Running",
        "verifying" => "Verifying",
        "countdown_next" => "Waiting",
        "paused_user" => "Asleep",
        "paused_needs_you" | "awaiting_approval" => "Needs you",
        "stopping" => "Stopping",
        "stopped" => "Stopped",
        "done" => "Done",
        "failed" => "Failed",
        _ => "Status unavailable",
    }
    .to_string()
}

/// "One-shot" for a bounded Wisp, "Standing" for one that keeps watching.
#[uniffi::export]
pub fn wp_lifetime_label(lifetime: String) -> String {
    match lifetime.as_str() {
        "bounded" => "One-shot",
        "standing" => "Standing",
        _ => "Wisp",
    }
    .to_string()
}

/// A check is under way: the worker or verifier is running, or the next check is counting down.
#[uniffi::export]
pub fn wp_is_checking(status: String) -> bool {
    matches!(
        status.as_str(),
        "running_worker" | "verifying" | "countdown_next"
    )
}

/// The Wisp will never check again.
#[uniffi::export]
pub fn wp_is_finished(status: String) -> bool {
    matches!(status.as_str(), "done" | "stopped" | "failed")
}

/// The Wisp is paused until the person answers it.
#[uniffi::export]
pub fn wp_needs_you(status: String) -> bool {
    matches!(status.as_str(), "paused_needs_you" | "awaiting_approval")
}

/// The person-facing name of a check's verdict, or `None` for one this client doesn't know.
#[uniffi::export]
pub fn wp_verdict_label(verdict: String) -> Option<String> {
    let label = match verdict.as_str() {
        "quiet" => "Quiet",
        "notify" => "Update",
        "needs_you" => "Needs you",
        "done" => "Done",
        "blocked" => "Blocked",
        _ => return None,
    };
    Some(label.to_string())
}

/// The errand prompt as it is sent: trimmed, and `None` when it is empty or longer than the
/// server accepts.
#[uniffi::export]
pub fn wp_normalized_prompt(prompt: String) -> Option<String> {
    let trimmed = prompt.trim();
    let scalars = trimmed.chars().count();
    (1..=WP_PROMPT_MAX_SCALARS)
        .contains(&scalars)
        .then(|| trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> String {
        v.to_string()
    }

    #[test]
    fn every_server_status_has_a_label() {
        for (status, label) in [
            ("draft", "Draft"),
            ("waiting_wake", "Watching"),
            ("running_worker", "Running"),
            ("verifying", "Verifying"),
            ("countdown_next", "Waiting"),
            ("paused_user", "Asleep"),
            ("paused_needs_you", "Needs you"),
            ("awaiting_approval", "Needs you"),
            ("stopping", "Stopping"),
            ("stopped", "Stopped"),
            ("done", "Done"),
            ("failed", "Failed"),
        ] {
            assert_eq!(wp_status_label(s(status), None), label, "{status}");
        }
        assert_eq!(wp_status_label(s("rewinding"), None), "Status unavailable");
    }

    #[test]
    fn a_blocked_pause_reads_as_blocked() {
        assert_eq!(
            wp_status_label(s("paused_needs_you"), Some(s("blocked"))),
            "Blocked"
        );
        assert_eq!(
            wp_status_label(s("waiting_wake"), Some(s("blocked"))),
            "Watching"
        );
    }

    #[test]
    fn state_groups() {
        assert!(wp_is_checking(s("countdown_next")));
        assert!(!wp_is_checking(s("waiting_wake")));
        assert!(wp_is_finished(s("failed")));
        assert!(!wp_is_finished(s("stopping")));
        assert!(wp_needs_you(s("awaiting_approval")));
        assert!(!wp_needs_you(s("paused_user")));
    }

    #[test]
    fn lifetime_and_verdict_labels() {
        assert_eq!(wp_lifetime_label(s("bounded")), "One-shot");
        assert_eq!(wp_lifetime_label(s("standing")), "Standing");
        assert_eq!(wp_lifetime_label(s("")), "Wisp");
        assert_eq!(wp_verdict_label(s("notify")).as_deref(), Some("Update"));
        assert_eq!(wp_verdict_label(s("unknown")), None);
    }

    #[test]
    fn prompt_is_trimmed_and_bounded_by_scalars() {
        assert_eq!(
            wp_normalized_prompt(s(" Check CI\n")).as_deref(),
            Some("Check CI")
        );
        assert_eq!(wp_normalized_prompt(s(" \n\t")), None);
        let at_limit = "é".repeat(WP_PROMPT_MAX_SCALARS);
        assert_eq!(wp_normalized_prompt(at_limit.clone()), Some(at_limit));
        assert_eq!(
            wp_normalized_prompt("x".repeat(WP_PROMPT_MAX_SCALARS + 1)),
            None
        );
    }
}
