//! The harness's helper binary inside a run's workspace. Today it is the
//! native PreToolUse hook the CLIs call before each tool (replacing
//! tool_hook.py and no_tools_hook.py, so a guest needs no Python):
//!
//!   vesper-harness policy-check [--check]
//!   vesper-harness no-tools [--check]
//!
//! Both print the hook's JSON answer on stdout and exit 0, failing closed.

use std::process::ExitCode;

use vesper_harness::policy::{PolicyEnv, no_tools, policy_check};

const USAGE: &str = "usage: vesper-harness policy-check [--check] | no-tools [--check]";

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((command, rest)) = args.split_first() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();
    let result = match command.as_str() {
        "policy-check" => policy_check(rest, &PolicyEnv::from_env(), stdin, stdout).await,
        "no-tools" => no_tools(rest, stdin, stdout).await,
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        // Only writing the answer can fail; the CLI then sees no decision
        // and treats the hook as failed.
        Err(e) => {
            eprintln!("vesper-harness {command}: {e}");
            ExitCode::FAILURE
        }
    }
}
