import Foundation
import Testing
@testable import VesperHost

@Suite("build-app.sh")
struct BuildAppScriptTests {
    @Test("signs client-only and local-stack bundles cleanly under macOS /bin/bash 3.2")
    func signsClientOnlyAndLocalStackUnderSystemBash() throws {
        // <repo>/macos/Tests/VesperHostTests/BuildAppScriptTests.swift
        let repoRoot = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
        let script = repoRoot.appendingPathComponent("macos/scripts/build_app_test.sh")

        let output = try UpdateInstaller.runTool("/bin/bash", [script.path])
        #expect(output.status == 0, "\(output.combined)")
    }
}
