//! Changed-only PR gates for Go, Python, JS/TS, Java (Maven/Gradle) and Rust.
//!
//! [`HELPER`] is a POSIX `sh` function, `vesper_changed`, that narrows a
//! language's build, lint or test sweep to what the changed files can affect
//! (reverse imports for Go and Python, the test runner's related-file mode for
//! JS/TS, owning plus dependent modules for Maven and Gradle, changed crates
//! plus their dependents and dev-dependents for Rust), falling back to
//! the full sweep when a manifest, lockfile or tool config changes. Inferred
//! gates ([`super::infer`]) call it, and so can any configured command.
//!
//! The runner prepends it to a gate script only when the command mentions it
//! ([`gate_script`]), so it needs nothing installed in the repository or VM.
//! It reads `VESPER_CHANGED_FILES`, which the runner always sets.

/// The `vesper_changed` shell function.
pub const HELPER: &str = include_str!("changed_only.sh");

/// The function name commands call.
pub const HELPER_NAME: &str = "vesper_changed";

/// Whether `run` calls the helper.
pub fn uses_helper(run: &str) -> bool {
    run.contains(HELPER_NAME)
}

/// A gate script for `run` in `work_dir`: `set -eu`, the helper when the
/// command calls it, the `cd`, then the command.
pub fn gate_script(work_dir: &str, run: &str, quote: impl Fn(&str) -> String) -> String {
    let mut script = "set -eu\n".to_string();
    if uses_helper(run) {
        script.push_str(HELPER);
        if !HELPER.ends_with('\n') {
            script.push('\n');
        }
    }
    if !work_dir.is_empty() && work_dir != "." {
        script.push_str(&format!("cd {}\n", quote(work_dir)));
    }
    script.push_str(run);
    script.push('\n');
    script
}

/// A changed-only command: its result depends on the changed files, not just
/// the tree, so it must never be served from the tree-hash result cache.
pub fn command(
    name: String,
    dir: &str,
    run: &str,
    when_changed: &[String],
) -> super::config::CommandSpec {
    super::config::CommandSpec {
        name,
        dir: dir.to_string(),
        run: run.to_string(),
        when_changed: when_changed.to_vec(),
        hermetic: false,
        ..super::config::CommandSpec::default()
    }
}

#[cfg(test)]
#[path = "changed_only_tests.rs"]
mod tests;
