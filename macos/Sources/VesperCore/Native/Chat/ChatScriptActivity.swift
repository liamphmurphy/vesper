import Foundation
import VesperClient

// MARK: - Code Mode scripts (`run_script`)

extension TaScriptCall: Identifiable {}

/// A `run_script` call as the server reported it (`rust/crates/vesper-mcp/src/tools/codemode.rs`).
/// Harnesses never see the calls inside a script, so these events are the only record of
/// them on every harness.
public typealias ChatScriptRun = TaScriptRun

extension TaScriptRun: Identifiable {}
