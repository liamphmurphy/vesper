import Foundation
import Testing
@testable import VesperHost

@Suite("UpdateInstaller")
struct UpdateInstallerTests {
    @Test("runTool drains stderr concurrently so >128 KB on stderr before stdout never deadlocks")
    func runToolDoesNotDeadlockOnLargeStderrBeforeStdout() throws {
        let stderrBytes = 192 * 1024
        let stdoutMarker = "stdout-after-large-stderr"
        let script = """
        dd if=/dev/zero bs=1024 count=192 2>/dev/null | LC_ALL=C tr '\\000' 'E' >&2
        printf '%s' '\(stdoutMarker)'
        """

        let output = try UpdateInstaller.runTool("/bin/sh", ["-c", script])

        #expect(output.status == 0)
        #expect(output.stderr.count == stderrBytes)
        #expect(output.stderr.allSatisfy { $0 == UInt8(ascii: "E") })
        #expect(String(data: output.stdout, encoding: .utf8) == stdoutMarker)
    }
}
