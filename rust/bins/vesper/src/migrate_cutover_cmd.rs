//! CLI entrypoint for resumable content-addressed instance cutover (`vesper migrate --to https://...`).

use std::path::PathBuf;

use clap::Args;

use crate::commands::Shutdown;

#[derive(Args, Debug, Default, Clone, PartialEq, Eq)]
pub struct MigrateArgs {
    /// Target remote Vesper server URL for resumable instance cutover (when omitted, runs SQL schema migrations).
    #[arg(long = "to")]
    pub to: Option<String>,
    /// Environment variable holding the target owner bearer/device token (defaults to `VESPER_MIGRATE_TOKEN`).
    #[arg(long = "token-env")]
    pub token_env: Option<String>,
    /// Path to local JSON checkpoint state file for resumable blob/table uploads.
    #[arg(long = "state-file")]
    pub state_file: Option<PathBuf>,
    /// Replace existing workspace data on the target server.
    #[arg(long = "replace", default_value_t = false)]
    pub replace: bool,
    /// Environment variable holding the passphrase used to wrap `SECRETS_KEY` verification metadata.
    #[arg(long = "passphrase-env")]
    pub passphrase_env: Option<String>,
    /// Run Phase A online CAS blob pre-sync only without final table cutover.
    #[arg(long = "blobs-only", default_value_t = false)]
    pub blobs_only: bool,
}

pub async fn run_migrate_cutover(args: MigrateArgs, _shutdown: Shutdown) -> anyhow::Result<()> {
    anyhow::bail!("migrate cutover CLI not yet wired: {:?}", args.to)
}
