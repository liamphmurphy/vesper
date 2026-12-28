import Foundation
import VesperClient

// MARK: - Code Mode scripts (`run_script`)

extension TaScriptCall: Identifiable {}

/// A `run_script` call as the server reported it. Code Mode is gone, but past transcripts
/// keep these events, and harnesses never saw the calls inside a script, so they are the
/// only record of them.
public typealias ChatScriptRun = TaScriptRun

extension TaScriptRun: Identifiable {}
