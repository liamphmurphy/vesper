//! Continuation brief for a fresh harness session.
//! Port of `server/internal/runs/brief.go`.

/// Renders a short continuation summary so a fresh harness session can
/// continue a run without replaying full history.
pub fn run_brief() -> String {
    "Continue from where the previous session left off. The code in the checkout is the source of truth.\n"
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::run_brief;

    #[test]
    fn brief_points_at_the_checkout() {
        assert!(run_brief().ends_with("source of truth.\n"));
    }
}
