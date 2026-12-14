import Foundation
import VesperClient

/// Pictures a shell command by the tools it runs, not by what one repository calls its scripts.
///
/// Thin Swift adapter over `rust/vesper-client` (`store::turn_activity::shell`).
enum ShellCommandActivity {
    static func status(of command: String) -> ChatStatusInfo {
        ChatStatusInfo(taShellCommandStatus(command: command))
    }
}
