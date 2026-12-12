//! CLI entrypoints for zero-DB `vesper runner` (`enroll`, `drain`, and outbound Node Link `connect`).

use std::path::PathBuf;

use clap::{Args, Subcommand};

use crate::commands::Shutdown;

#[derive(Args, Debug, Default, Clone, PartialEq, Eq)]
pub struct RunnerCliArgs {
    #[command(subcommand)]
    pub action: Option<RunnerSubcommand>,
}

#[derive(Subcommand, Debug, Clone, PartialEq, Eq)]
pub enum RunnerSubcommand {
    /// Redeem a one-time `vre_…` enrollment code (from `RUNNER_ENROLL_TOKEN`) into `node.key`.
    Enroll(RunnerEnrollArgs),
    /// Cordon/drain this enrolled runner node over the control-plane API.
    Drain(RunnerDrainArgs),
    /// Run zero-DB compute node over outbound WebSocket Node Link.
    Connect(RunnerConnectArgs),
}

#[derive(Args, Debug, Default, Clone, PartialEq, Eq)]
pub struct RunnerEnrollArgs {
    #[arg(long = "server-url", env = "RUNNER_SERVER_URL")]
    pub server_url: String,
    #[arg(
        long = "data-dir",
        env = "RUNNER_DATA_DIR",
        default_value = "/var/lib/vesper-runner"
    )]
    pub data_dir: PathBuf,
    #[arg(long = "node-id", env = "RUNNER_NODE_ID")]
    pub node_id: Option<String>,
    #[arg(long = "name", env = "RUNNER_NODE_NAME")]
    pub name: Option<String>,
    #[arg(long = "slots", env = "RUNNER_MAX_CONCURRENT", default_value_t = 4)]
    pub slots: u32,
    #[arg(long = "ac-only", env = "RUNNER_AC_ONLY", default_value_t = false)]
    pub ac_only: bool,
}

#[derive(Args, Debug, Default, Clone, PartialEq, Eq)]
pub struct RunnerDrainArgs {
    #[arg(long = "server-url", env = "RUNNER_SERVER_URL")]
    pub server_url: String,
    #[arg(
        long = "data-dir",
        env = "RUNNER_DATA_DIR",
        default_value = "/var/lib/vesper-runner"
    )]
    pub data_dir: PathBuf,
    #[arg(long = "node-id", env = "RUNNER_NODE_ID")]
    pub node_id: Option<String>,
    #[arg(long = "timeout-secs", default_value_t = 30)]
    pub timeout_secs: u64,
}

#[derive(Args, Debug, Default, Clone, PartialEq, Eq)]
pub struct RunnerConnectArgs {
    #[arg(long = "server-url", env = "RUNNER_SERVER_URL")]
    pub server_url: String,
    #[arg(
        long = "data-dir",
        env = "RUNNER_DATA_DIR",
        default_value = "/var/lib/vesper-runner"
    )]
    pub data_dir: PathBuf,
    #[arg(long = "node-id", env = "RUNNER_NODE_ID")]
    pub node_id: Option<String>,
}

pub fn should_use_zero_db_runner(args: &RunnerCliArgs) -> bool {
    if args.action.is_some() {
        return true;
    }
    let has_db = std::env::var("DATABASE_URL")
        .ok()
        .is_some_and(|v| !v.trim().is_empty());
    let has_server = std::env::var("RUNNER_SERVER_URL")
        .ok()
        .is_some_and(|v| !v.trim().is_empty());
    !has_db && has_server
}

pub async fn run_runner_cli(args: RunnerCliArgs, _shutdown: Shutdown) -> anyhow::Result<()> {
    anyhow::bail!("zero-DB runner CLI not yet wired: {args:?}")
}
