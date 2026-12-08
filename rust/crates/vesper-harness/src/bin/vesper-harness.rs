//! The harness's helper binary inside a run's workspace. Today it is the
//! native PreToolUse hook the CLIs call before each tool (replacing
//! tool_hook.py and no_tools_hook.py, so a guest needs no Python):
//!
//!   vesper-harness policy-check [--check]
//!   vesper-harness no-tools [--check]
//!
//! Both print the hook's JSON answer on stdout and exit 0, failing closed.
//! It also replaces Antigravity's agy_policy.py and agy_launch.py:
//!
//!   vesper-harness agy-policy
//!   vesper-harness agy-launch [--config PATH] PROGRAM [ARGS...]
//!
//! agy-policy answers agy's PreToolUse/PreInvocation/PostInvocation/Stop
//! hooks on stdout and exits 0; agy-launch installs the turn's agy config and
//! execs PROGRAM, or prints a result line and exits 1.

use std::process::ExitCode;

use vesper_harness::antigravity::{AgyHookEnv, agy_launch_main, agy_policy};
use vesper_harness::policy::{PolicyEnv, no_tools, policy_check};

const USAGE: &str = "usage: vesper-harness policy-check [--check] | no-tools [--check] | agy-policy | agy-launch [--config PATH] PROGRAM [ARGS...]";

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((command, rest)) = args.split_first() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if command == "agy-launch" {
        return agy_launch_main(rest);
    }
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();
    let result = match command.as_str() {
        "policy-check" => policy_check(rest, &PolicyEnv::from_env(), stdin, stdout).await,
        "no-tools" => no_tools(rest, stdin, stdout).await,
        "agy-policy" => agy_policy(&AgyHookEnv::from_env(), stdin, stdout).await,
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
