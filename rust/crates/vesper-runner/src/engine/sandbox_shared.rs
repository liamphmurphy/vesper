//! Paths and contracts shared by the sandbox backends.
//!
//! Ported from `server/internal/runner/sandbox_shared.go`.

/// The checkout inside a run's sandbox.
pub const WORKSPACE_PATH: &str = "/workspace";
/// The harness user's home inside a run's sandbox.
pub const HOME_PATH: &str = "/home/node";
/// The Claude login file, relative to the home.
pub const CLAUDE_AUTH_PATH: &str = ".claude/.credentials.json";
/// The Codex login file, relative to the home.
pub const CODEX_AUTH_PATH: &str = ".codex/auth.json";
