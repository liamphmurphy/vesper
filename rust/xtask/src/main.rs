//! Pure-Rust repository automation, linters, icon generation, and model codegen.
//!
//! Replaces the legacy Node.js `.mjs` icon generators and Python `.py` linters/generators.

mod check_gates_parity;
mod check_node_deps;
mod check_run_transitions;
mod check_sql;
mod gen_icons;
mod gen_models;
mod glob;
mod lint_gpui;
mod lint_macos;
mod lint_vendor;
mod rust_changed;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "xtask", about = "Vesper repository automation and linters")]
struct Cli {
    /// Override the repository root path (defaults to auto-discovery).
    #[arg(long, global = true)]
    repo_root: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check macOS/iOS Swift entrypoints, VesperCore Rust-boundary lock, LOC ratchet, and script policy.
    LintMacos,
    /// Check new GPUI colors, text sizes and shared button labels.
    LintGpui,
    /// Diff-scoped vendor-agnostic tooling gate across Swift and Rust.
    LintVendor {
        /// Read unified diff from a file (`-` for stdin) instead of running git diff.
        #[arg(long)]
        diff_file: Option<PathBuf>,
    },
    /// Verify `.vesper/gates.yaml` v2 schema, embedded Rust files, and CI/Makefile parity.
    CheckGatesParity,
    /// Verify the zero-DB `vesper-node` crate never depends on `sqlx` or `vesper-db`.
    CheckNodeDeps,
    /// Verify run `state` / turn `status` transitions are written only in the runner store.
    CheckRunTransitions,
    /// Verify every Rust SQL literal in `rust/crates` and `rust/bins` against a migrated Postgres DB.
    CheckSql {
        /// Target migrated Postgres URL (if omitted, creates & migrates a scratch DB on TEST_DATABASE_URL).
        database_url: Option<String>,
    },
    /// Run a Rust PR gate (lint, test, bins, sql) scoped to the workspace crates affected by the changed files.
    RustChanged {
        mode: rust_changed::Mode,
        /// Print the decision and the commands without running anything.
        #[arg(long)]
        plan: bool,
    },
    /// Regenerate `macos/Resources/AppIcon.icns` and `macos/Resources/tray/*.png` using `resvg`.
    GenIcons,
    /// Regenerate `rust/crates/vesper-db/src/models.rs` from a migrated Postgres catalog.
    GenDbModels {
        /// Migrated Postgres database URL.
        database_url: String,
    },
    /// Regenerate `rust/crates/vesper-runner-base/src/store/models.rs` from a migrated Postgres catalog.
    GenRunnerStoreModels {
        /// Migrated Postgres database URL.
        database_url: String,
    },
}

fn resolve_repo_root(explicit: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(root) = explicit {
        return root
            .canonicalize()
            .with_context(|| format!("canonicalize repo root {}", root.display()));
    }
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    if let Some(root) = manifest_dir.parent().and_then(Path::parent)
        && root.join("Makefile").is_file()
    {
        return Ok(root.to_path_buf());
    }
    let mut cur = std::env::current_dir().context("resolve current directory")?;
    loop {
        if cur.join("Makefile").is_file() && cur.join("rust/Cargo.toml").is_file() {
            return Ok(cur);
        }
        if !cur.pop() {
            anyhow::bail!("could not locate Vesper repository root");
        }
    }
}

fn run(cli: Cli) -> Result<bool> {
    let root = resolve_repo_root(cli.repo_root)?;
    match cli.command {
        Command::LintGpui => lint_gpui::run(&root),
        Command::LintMacos => lint_macos::run(&root),
        Command::LintVendor { diff_file } => lint_vendor::run(&root, diff_file.as_deref()),
        Command::CheckGatesParity => check_gates_parity::run(&root),
        Command::CheckNodeDeps => check_node_deps::run(&root),
        Command::CheckRunTransitions => check_run_transitions::run(&root),
        Command::CheckSql { database_url } => check_sql::run(&root, database_url.as_deref()),
        Command::RustChanged { mode, plan } => rust_changed::run(&root, mode, plan),
        Command::GenIcons => {
            gen_icons::run(&root)?;
            Ok(true)
        }
        Command::GenDbModels { database_url } => {
            gen_models::gen_db_models(&root, &database_url)?;
            Ok(true)
        }
        Command::GenRunnerStoreModels { database_url } => {
            gen_models::gen_runner_store_models(&root, &database_url)?;
            Ok(true)
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(err) => {
            eprintln!("xtask error: {err:#}");
            ExitCode::FAILURE
        }
    }
}
