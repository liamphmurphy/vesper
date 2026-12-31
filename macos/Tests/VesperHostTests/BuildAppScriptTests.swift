import Foundation
import Testing
@testable import VesperHost

@Suite("build-app.sh")
struct BuildAppScriptTests {
    private static var repoRoot: URL {
        // <repo>/macos/Tests/VesperHostTests/BuildAppScriptTests.swift
        URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
    }

    @Test("signs client-only and local-stack bundles with flat and Info.plist resource bundles under macOS /bin/bash 3.2")
    func signsClientOnlyAndLocalStackUnderSystemBash() throws {
        let script = Self.repoRoot.appendingPathComponent("macos/scripts/build_app_test.sh")

        let output = try UpdateInstaller.runTool("/bin/bash", [script.path])
        #expect(output.status == 0, "\(output.combined)")
    }

    @Test("publishes GitHub release assets safely across independent Linux and macOS lanes")
    func publishesGitHubReleaseAssetsIndependently() throws {
        let script = Self.repoRoot.appendingPathComponent("scripts/publish_github_release_test.sh")

        let output = try UpdateInstaller.runTool("/bin/bash", [script.path])
        #expect(output.status == 0, "\(output.combined)")
    }
}
