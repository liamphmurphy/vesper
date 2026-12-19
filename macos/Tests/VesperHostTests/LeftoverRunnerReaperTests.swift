import Darwin
import Foundation
import Testing
@testable import VesperHost

struct LeftoverRunnerReaperTests {
    private let dir = "/Users/me/Library/Application Support/vesper-desktop/contributed-runners/p/microvm"

    @Test func matchesOnlyRunnerConnectOnThatDataDir() {
        let bin = "/Applications/Vesper.app/Contents/Resources/bin/vesper"
        #expect(LeftoverRunnerReaper.isRunnerConnect(
            argv: [bin, "runner", "connect", "--server-url", "https://x", "--data-dir", dir, "--node-id", "n"],
            stateDirectory: dir
        ))
        #expect(LeftoverRunnerReaper.isRunnerConnect(
            argv: [bin, "runner", "connect", "--data-dir=\(dir)/"],
            stateDirectory: dir
        ))
        // Another role's or profile's directory, another subcommand, another binary.
        #expect(!LeftoverRunnerReaper.isRunnerConnect(
            argv: [bin, "runner", "connect", "--data-dir", dir + "-other"],
            stateDirectory: dir
        ))
        #expect(!LeftoverRunnerReaper.isRunnerConnect(
            argv: [bin, "runner", "enroll", "--data-dir", dir],
            stateDirectory: dir
        ))
        #expect(!LeftoverRunnerReaper.isRunnerConnect(
            argv: [bin, "app", "--data-dir", dir],
            stateDirectory: dir
        ))
        #expect(!LeftoverRunnerReaper.isRunnerConnect(
            argv: ["/usr/bin/vim", "runner", "connect", "--data-dir", dir],
            stateDirectory: dir
        ))
        #expect(!LeftoverRunnerReaper.isRunnerConnect(argv: [bin, "runner", "connect"], stateDirectory: dir))
        #expect(!LeftoverRunnerReaper.isRunnerConnect(argv: [], stateDirectory: dir))
    }

    /// Copies `system` to `dest` (a `vesper` or `vesper-vz` stand-in: the
    /// reaper checks the executable's name, then its argv), re-signed ad hoc
    /// because a copied system binary's own signature no longer runs.
    private func install(_ system: String, at dest: URL) throws {
        try FileManager.default.createDirectory(at: dest.deletingLastPathComponent(), withIntermediateDirectories: true)
        try FileManager.default.copyItem(at: URL(fileURLWithPath: system), to: dest)
        let sign = Process()
        sign.executableURL = URL(fileURLWithPath: "/usr/bin/codesign")
        sign.arguments = ["-s", "-", "-f", dest.path]
        sign.standardOutput = FileHandle.nullDevice
        sign.standardError = FileHandle.nullDevice
        try sign.run()
        sign.waitUntilExit()
        #expect(sign.terminationStatus == 0)
    }

    /// `vesper runner connect --data-dir <dataDir>` that idles (`yes`).
    private func idleRunner(_ bin: URL, dataDir: URL) throws -> Process {
        let proc = Process()
        proc.executableURL = bin
        proc.arguments = ["runner", "connect", "--data-dir", dataDir.path]
        proc.standardOutput = FileHandle.nullDevice
        try proc.run()
        return proc
    }

    private func eventually(_ condition: () -> Bool) async {
        for _ in 0..<200 where !condition() {
            try? await Task.sleep(for: .milliseconds(20))
        }
    }

    @Test func stopsLeftoverRunnersAndTheirVesperVzOnTheDirectoryAndSparesOthers() async throws {
        let tmp = FileManager.default.temporaryDirectory
            .appendingPathComponent("leftover-runner-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: tmp) }
        let stateDir = tmp.appendingPathComponent("microvm", isDirectory: true)
        let otherDir = tmp.appendingPathComponent("host", isDirectory: true)
        let idleVesper = tmp.appendingPathComponent("idle/vesper")
        let shellVesper = tmp.appendingPathComponent("shell/vesper")
        let vz = tmp.appendingPathComponent("shell/vesper-vz")
        try install("/usr/bin/yes", at: idleVesper)
        try install("/bin/bash", at: shellVesper)
        try install("/usr/bin/yes", at: vz)

        // The leftover: a `vesper … runner connect --data-dir <stateDir>`
        // with a `vesper-vz` child, as a runner that booted VMs has.
        let leftover = Process()
        leftover.executableURL = shellVesper
        leftover.arguments = [
            "-c", #""$VZ" >/dev/null & wait"#, "runner", "connect", "--data-dir", stateDir.path,
        ]
        leftover.environment = ["VZ": vz.path]
        try leftover.run()
        let owned = try idleRunner(idleVesper, dataDir: stateDir)
        let otherRole = try idleRunner(idleVesper, dataDir: otherDir)
        var helpers: [pid_t] = []
        defer {
            for pid in [leftover.processIdentifier, owned.processIdentifier, otherRole.processIdentifier] + helpers {
                kill(pid, SIGKILL)
            }
        }
        await eventually {
            helpers = LeftoverRunnerReaper.children(of: leftover.processIdentifier)
                .filter { LeftoverRunnerReaper.executableName(of: $0) == "vesper-vz" }
            return !helpers.isEmpty
        }
        let helper = try #require(helpers.first)

        let found = LeftoverRunnerReaper.leftoverRunners(
            stateDirectory: stateDir,
            excluding: [owned.processIdentifier]
        )
        #expect(found == [leftover.processIdentifier])

        let stopped = await LeftoverRunnerReaper.stopLeftoverRunners(
            stateDirectory: stateDir,
            excluding: [owned.processIdentifier]
        )
        #expect(stopped == [leftover.processIdentifier])
        leftover.waitUntilExit()
        await eventually { LeftoverRunnerReaper.executableName(of: helper) == nil }
        #expect(LeftoverRunnerReaper.executableName(of: helper) == nil)
        #expect(owned.isRunning)
        #expect(otherRole.isRunning)
    }
}
