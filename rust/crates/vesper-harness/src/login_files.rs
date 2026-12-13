/// Harness login files a turn may write at the checkout root, relative to it.
/// They hold live credentials, so they are never committed or checkpointed.
pub const HARNESS_LOGIN_FILES: &[&str] = &[
    ".claude/.credentials.json",
    ".codex/auth.json",
    ".gemini/oauth_creds.json",
    ".gemini/antigravity-cli/oauth_creds.bin",
    ".config/gcloud/application_default_credentials.json",
];
