//! Command vesper: the Rust port of the single Vesper server binary
//! (`server/cmd/vesper`). Phase 0 ports these subcommands:
//!
//! ```text
//! vesper serve         run migrations, ensure buckets, serve HTTP (default)
//! vesper migrate       run migrations and exit
//! vesper healthcheck   exit 0 if the local API reports healthy
//! vesper sign-in-link  print a one-time link that signs a browser in (-code: just the code)
//! ```
//!
//! The Go binary's other subcommands (app, runner, export, ...) say so and
//! exit 1 until they are ported.

mod commands;
mod logging;
mod serve;

use std::process::ExitCode;

use anyhow::anyhow;
use clap::{Parser, Subcommand};

use commands::Shutdown;

#[derive(Parser)]
#[command(name = "vesper", about = "The Vesper server (Rust port, Phase 0)")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run migrations, ensure buckets and serve HTTP (the default).
    Serve,
    /// Run migrations and exit.
    Migrate,
    /// Exit 0 if the local API reports healthy (for container probes).
    Healthcheck,
    /// Print a one-time link that signs a browser in.
    SignInLink {
        /// `-code` prints only the code. Go reads the raw argument, so the
        /// single-dash spelling is kept rather than a clap flag.
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = "-code"
        )]
        args: Vec<String>,
    },
    #[command(external_subcommand)]
    Other(Vec<String>),
}

/// Subcommands the Go binary has that aren't ported yet.
const NOT_YET_PORTED: &[&str] = &[
    "app",
    "app-import",
    "runner",
    "export",
    "import",
    "local-harness",
    "doctor",
    "pack",
];

#[tokio::main]
async fn main() -> ExitCode {
    logging::init();
    let cli = Cli::parse();
    let shutdown = Shutdown::install();
    let result = match cli.command.unwrap_or(Command::Serve) {
        Command::Serve => serve::serve(shutdown).await,
        Command::Migrate => commands::migrate_only(shutdown).await,
        Command::Healthcheck => commands::healthcheck().await,
        Command::SignInLink { args } => {
            let code_only = args.first().is_some_and(|a| a == "-code");
            commands::print_sign_in_link(code_only, shutdown).await
        }
        Command::Other(args) => Err(unknown(args.first().map_or("", String::as_str))),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!(err = %format!("{err:#}"), "exit");
            ExitCode::FAILURE
        }
    }
}

fn unknown(cmd: &str) -> anyhow::Error {
    if NOT_YET_PORTED.contains(&cmd) {
        anyhow!("command {cmd:?} isn't in the Rust server yet: use the Go binary")
    } else {
        anyhow!("unknown command {cmd:?} (want serve|migrate|healthcheck|sign-in-link)")
    }
}
