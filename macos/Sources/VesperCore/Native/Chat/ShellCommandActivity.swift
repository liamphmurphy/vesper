import Foundation
import VesperClient

/// Pictures a shell command by the tools it runs, not by what one repository calls its scripts.
///
/// Thin Swift adapter over `rust/vesper-client` (`store::turn_activity::shell`).
enum ShellCommandActivity {
    static func status(of command: String) -> ChatStatusInfo {
        ChatStatusInfo(taShellCommandStatus(command: command))
    }

    /// The command a harness wrapped in a shell: `bash -lc 'make test'` is `make test`.
    static func unwrapped(_ command: String) -> String {
        taShellCommandUnwrapped(command: command)
    }
}
