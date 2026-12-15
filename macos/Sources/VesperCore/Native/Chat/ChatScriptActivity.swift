import Foundation
import VesperClient

// MARK: - Code Mode scripts (`run_script`)

/// How a `run_script` call ended (`codemode` in `rust/crates/vesper-runner-base/src/codemode.rs`), or
/// `running` until its finished event arrives.
public typealias ChatScriptStatus = TaScriptStatus

/// One tool call a script made, from its `script` run events with `phase: "call"`.
public typealias ChatScriptCall = TaScriptCall

extension TaScriptCall: Identifiable {}

/// A `run_script` call as the server reported it (`rust/crates/vesper-mcp/src/tools/codemode.rs`).
/// Harnesses never see the calls inside a script, so these events are the only record of
/// them on every harness.
public typealias ChatScriptRun = TaScriptRun

extension TaScriptRun: Identifiable {}
