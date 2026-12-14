//! Command vesper: the single Vesper server binary.
//!
//! ```text
//! vesper serve          run migrations, ensure buckets, serve HTTP (default)
//! vesper app            run desktop-app supervisor (embedded Postgres + API + runner)
//! vesper app-import     inspect or import a backup archive into desktop storage
//! vesper migrate        run migrations and exit
//! vesper runner         zero-DB compute node over Node Link (enroll / drain / connect)
//! vesper healthcheck    exit 0 if the local API reports healthy
//! vesper export         write every table and stored object to one archive (-o FILE)
//! vesper import         load such an archive into this instance ([--replace] FILE)
//! vesper sign-in-link   print a one-time link that signs a browser in (-code: just the code)
//! vesper local-harness  run a local-model harness turn
//! vesper doctor         run local environment/DB/blob/harness health diagnostics
//! vesper pack           inspect, install, or export vesper-pack.json bundles
//! ```

mod app_wiring;
mod commands;
mod companion_tls;
#[cfg(test)]
mod golden_spine_tests;
mod harness_creds;
mod host_job_workers;
mod logging;
mod migrate_cutover_cmd;
mod node_jobs;
mod node_workloads;
mod runner_node_cmd;
mod serve;
mod subcommands;
mod vz;
mod wiring;
mod workers;

use std::process::ExitCode;

use clap::{Parser, Subcommand};

use commands::Shutdown;
use migrate_cutover_cmd::MigrateArgs;
use runner_node_cmd::RunnerCliArgs;
use subcommands::{
    AppArgs, AppImportArgs, DoctorArgs, ExportArgs, ImportArgs, PackArgs, SearchArgs,
};

#[derive(Parser, Debug, PartialEq, Eq)]
#[command(name = "vesper", about = "The Vesper server (Rust port)")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
enum Command {
    /// Run migrations, ensure buckets and serve HTTP (the default).
    Serve,
    /// Run all-in-one desktop-app supervisor (API + runner + local storage).
    App(AppArgs),
    /// Inspect or import a backup archive into Vesper desktop storage.
    AppImport(AppImportArgs),
    /// Run migrations and exit (or migrate instance to a remote server with `--to https://...`).
    Migrate(MigrateArgs),
    /// Run a zero-DB runner node over Node Link (`connect`, the default), or `enroll` / `drain` it.
    Runner(RunnerCliArgs),
    /// Exit 0 if the local API reports healthy (for container probes).
    Healthcheck,
    /// Write every table and stored object to one archive (-o FILE|-).
    Export(ExportArgs),
    /// Load an exported archive into this instance ([--replace] FILE|-).
    Import(ImportArgs),
    /// Print a one-time link that signs a browser in.
    SignInLink {
        /// `-code` prints only the code. The raw argument is read, so the
        /// single-dash spelling is kept rather than a clap flag.
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = "-code"
        )]
        args: Vec<String>,
    },
    /// Run a local-model harness turn (reads VESPER_LOCAL_* env vars).
    LocalHarness {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Run local environment, database, blob, and harness diagnostics.
    Doctor(DoctorArgs),
    /// Inspect, install, or export Vesper capability packs.
    Pack(PackArgs),
    /// Manage the keyword search index (`search rebuild`).
    Search(SearchArgs),
}

/// Single-dash long flags are accepted (e.g. `vesper app
/// -data-dir /x -addr 127.0.0.1:8080`, as `StackLaunch` in macOS passes).
/// Normalize those known flags to `--<flag>` before `clap` parses them so
/// both spellings work seamlessly while leaving `sign-in-link -code` and
/// `local-harness` passthrough args untouched.
fn normalize_go_flags(args: impl IntoIterator<Item = String>) -> Vec<String> {
    const GO_LONG_FLAGS: &[&str] = &[
        "data-dir",
        "addr",
        "companion-addr",
        "inspect",
        "drop-secrets",
        "password-file",
        "replace",
        "plaintext",
        "output",
        "json",
        "repair",
    ];
    let mut out = Vec::new();
    let mut iter = args.into_iter();
    if let Some(bin) = iter.next() {
        out.push(bin);
    }
    let Some(subcmd) = iter.next() else {
        return out;
    };
    let passthrough = matches!(subcmd.as_str(), "sign-in-link" | "local-harness");
    out.push(subcmd);
    if passthrough {
        out.extend(iter);
        return out;
    }
    let mut after_sep = false;
    for arg in iter {
        if after_sep {
            out.push(arg);
            continue;
        }
        if arg == "--" {
            after_sep = true;
            out.push(arg);
            continue;
        }
        if let Some(rest) = arg.strip_prefix('-').filter(|r| !r.starts_with('-')) {
            let name = rest.split_once('=').map_or(rest, |(k, _)| k);
            if GO_LONG_FLAGS.contains(&name) {
                out.push(format!("--{rest}"));
                continue;
            }
        }
        out.push(arg);
    }
    out
}

/// Worker thread stack size for the Tokio runtime (8 MiB, matching standard OS
/// main-thread stacks so deep unoptimized debug futures in `vesper-runner` do
/// not overflow Tokio's 2 MiB default worker stack).
const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;

fn main() -> ExitCode {
    // `vesper sandbox-exec POLICY -- CMD...` (contained turns) applies a
    // kernel sandbox to itself and execs CMD. Dispatched before logging,
    // clap and the runtime: it forks, so no other thread may exist yet.
    let mut args = std::env::args_os();
    if args.nth(1).as_deref()
        == Some(std::ffi::OsStr::new(
            vesper_node::contained::SANDBOX_EXEC_SUBCOMMAND,
        ))
    {
        let code = vesper_node::contained::sandbox_exec_main(std::env::args_os().skip(1).collect());
        return ExitCode::from(u8::try_from(code).unwrap_or(1));
    }
    logging::init();
    // Install aws-lc-rs as the process-wide rustls provider so all TLS 1.3
    // connections (companion HTTPS, mail, reqwest, WebSockets) negotiate
    // hybrid post-quantum X25519MLKEM768 key exchange.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let cli = Cli::parse_from(normalize_go_flags(std::env::args()));
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .thread_stack_size(WORKER_STACK_BYTES)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            tracing::error!(err = %err, "build tokio runtime");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(async move {
        let shutdown = Shutdown::install();
        let result = match cli.command.unwrap_or(Command::Serve) {
            Command::Serve => serve::serve(shutdown).await,
            Command::App(args) => subcommands::run_app(args, shutdown).await,
            Command::AppImport(args) => subcommands::run_app_import(args, shutdown).await,
            Command::Migrate(args) => {
                if args.to.is_some() {
                    migrate_cutover_cmd::run_migrate_cutover(args, shutdown).await
                } else {
                    commands::migrate_only(shutdown).await
                }
            }
            Command::Runner(args) => runner_node_cmd::run_runner_cli(args, shutdown).await,
            Command::Healthcheck => commands::healthcheck().await,
            Command::Export(args) => subcommands::run_export(args, shutdown).await,
            Command::Import(args) => subcommands::run_import(args, shutdown).await,
            Command::SignInLink { args } => {
                let code_only = args.first().is_some_and(|a| a == "-code");
                commands::print_sign_in_link(code_only, shutdown).await
            }
            Command::LocalHarness { args } => subcommands::run_local_harness(args, shutdown).await,
            Command::Doctor(args) => subcommands::run_doctor(args, shutdown).await,
            Command::Pack(args) => subcommands::run_pack(args),
            Command::Search(args) => subcommands::run_search(args, shutdown).await,
        };
        match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                tracing::error!(err = %format!("{err:#}"), "exit");
                ExitCode::FAILURE
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use subcommands::{PackCommand, is_loopback_host_port};

    #[test]
    fn parses_all_subcommands() {
        // Default (no subcommand -> None -> Serve)
        let cli = Cli::try_parse_from(["vesper"]).expect("default");
        assert_eq!(cli.command, None);

        assert_eq!(
            Cli::try_parse_from(["vesper", "serve"])
                .expect("serve")
                .command,
            Some(Command::Serve)
        );
        assert_eq!(
            Cli::try_parse_from(["vesper", "migrate"])
                .expect("migrate")
                .command,
            Some(Command::Migrate(MigrateArgs::default()))
        );
        assert_eq!(
            Cli::try_parse_from(["vesper", "runner"])
                .expect("runner")
                .command,
            Some(Command::Runner(RunnerCliArgs::default()))
        );
        assert_eq!(
            Cli::try_parse_from(["vesper", "healthcheck"])
                .expect("healthcheck")
                .command,
            Some(Command::Healthcheck)
        );

        let cli = Cli::try_parse_from(["vesper", "sign-in-link", "-code"]).expect("sign-in-link");
        assert_eq!(
            cli.command,
            Some(Command::SignInLink {
                args: vec!["-code".to_string()],
            })
        );

        let cli = Cli::try_parse_from(["vesper", "export", "-o", "/tmp/backup.zip", "--plaintext"])
            .expect("export");
        assert_eq!(
            cli.command,
            Some(Command::Export(ExportArgs {
                output: "/tmp/backup.zip".to_string(),
                password_file: None,
                plaintext: true,
            }))
        );

        let cli = Cli::try_parse_from([
            "vesper",
            "import",
            "--replace",
            "--drop-secrets",
            "/tmp/backup.zip",
        ])
        .expect("import");
        assert_eq!(
            cli.command,
            Some(Command::Import(ImportArgs {
                replace: true,
                drop_secrets: true,
                password_file: None,
                archive: "/tmp/backup.zip".to_string(),
            }))
        );

        let cli = Cli::try_parse_from(["vesper", "pack", "inspect", "vesper-pack.json"])
            .expect("pack inspect");
        assert_eq!(
            cli.command,
            Some(Command::Pack(PackArgs {
                command: PackCommand::Inspect {
                    path: PathBuf::from("vesper-pack.json"),
                },
            }))
        );

        let cli = Cli::try_parse_from(["vesper", "pack", "install", "vesper-pack.json"])
            .expect("pack install");
        assert_eq!(
            cli.command,
            Some(Command::Pack(PackArgs {
                command: PackCommand::Install {
                    path: PathBuf::from("vesper-pack.json"),
                },
            }))
        );

        let cli = Cli::try_parse_from(["vesper", "pack", "export", "-o", "out.json"])
            .expect("pack export");
        assert_eq!(
            cli.command,
            Some(Command::Pack(PackArgs {
                command: PackCommand::Export {
                    out: Some(PathBuf::from("out.json")),
                },
            }))
        );

        let cli =
            Cli::try_parse_from(["vesper", "doctor", "--json", "--repair", "reseed_defaults"])
                .expect("doctor");
        assert_eq!(
            cli.command,
            Some(Command::Doctor(DoctorArgs {
                json: true,
                repair: Some("reseed_defaults".to_string()),
                storage: false,
            }))
        );

        let cli = Cli::try_parse_from(["vesper", "doctor", "--storage"]).expect("doctor --storage");
        assert_eq!(
            cli.command,
            Some(Command::Doctor(DoctorArgs {
                json: false,
                repair: None,
                storage: true,
            }))
        );

        let cli = Cli::try_parse_from([
            "vesper",
            "local-harness",
            "--prompt-file",
            "/tmp/prompt.txt",
            "--model",
            "qwen2.5",
        ])
        .expect("local-harness");
        assert_eq!(
            cli.command,
            Some(Command::LocalHarness {
                args: vec![
                    "--prompt-file".to_string(),
                    "/tmp/prompt.txt".to_string(),
                    "--model".to_string(),
                    "qwen2.5".to_string(),
                ],
            })
        );

        let cli = Cli::try_parse_from([
            "vesper",
            "app",
            "--data-dir",
            "/tmp/vesper-app",
            "--addr",
            "127.0.0.1:9090",
            "--companion-addr",
            ":8443",
        ])
        .expect("app");
        assert_eq!(
            cli.command,
            Some(Command::App(AppArgs {
                data_dir: Some(PathBuf::from("/tmp/vesper-app")),
                addr: "127.0.0.1:9090".to_string(),
                companion_addr: Some(":8443".to_string()),
            }))
        );

        let cli = Cli::try_parse_from([
            "vesper",
            "app-import",
            "--inspect",
            "--data-dir",
            "/tmp/vesper-app",
            "/tmp/backup.vesper.enc",
        ])
        .expect("app-import");
        assert_eq!(
            cli.command,
            Some(Command::AppImport(AppImportArgs {
                inspect: true,
                data_dir: Some(PathBuf::from("/tmp/vesper-app")),
                drop_secrets: false,
                password_file: None,
                archive: PathBuf::from("/tmp/backup.vesper.enc"),
            }))
        );
    }

    #[test]
    fn parses_go_style_single_dash_flags() {
        let norm = normalize_go_flags(
            [
                "vesper",
                "app",
                "-data-dir",
                "/tmp/vesper-app",
                "-addr",
                "127.0.0.1:8080",
                "-companion-addr=:8443",
            ]
            .into_iter()
            .map(String::from),
        );
        let cli = Cli::try_parse_from(norm).expect("go single-dash app");
        assert_eq!(
            cli.command,
            Some(Command::App(AppArgs {
                data_dir: Some(PathBuf::from("/tmp/vesper-app")),
                addr: "127.0.0.1:8080".to_string(),
                companion_addr: Some(":8443".to_string()),
            }))
        );

        let sign = normalize_go_flags(
            ["vesper", "sign-in-link", "-code"]
                .into_iter()
                .map(String::from),
        );
        assert_eq!(sign, vec!["vesper", "sign-in-link", "-code"]);
    }

    #[test]
    fn loopback_addr_validation() {
        assert!(is_loopback_host_port("127.0.0.1:8080"));
        assert!(is_loopback_host_port("localhost:8080"));
        assert!(is_loopback_host_port("[::1]:8080"));
        assert!(!is_loopback_host_port("0.0.0.0:8080"));
        assert!(!is_loopback_host_port(":8080"));
        assert!(!is_loopback_host_port("192.168.1.10:8080"));
    }
}
