import Foundation
import XCTest
@testable import VesperCore

final class VMDepsSpaceTests: XCTestCase {
    func testSpaceScopeBadgeAndReceiptFormatting() {
        XCTAssertEqual(VMDepsDisplay.scopeBadge("space"), "Space toolchain")

        let saved = API.VMDependencyRequest(
            capability: "",
            chatId: "chat-1",
            createdAt: "2026-12-07T22:00:00Z",
            decisionScope: "space",
            flakeRef: "github:NixOS/nixpkgs/c555305170f8bdcc9d420912c04cdf3d6d61d08c",
            id: "req-1",
            kind: .spacePackages,
            packages: ["cargo", "rustc"],
            progress: API.VMDependencyProgress(message: "Saved 2 package(s) to Vesper"),
            reason: "Detected Cargo.toml",
            repoKey: "",
            spaceId: "space-1",
            spaceName: "Vesper",
            state: .installed
        )
        XCTAssertEqual(VMDepsDisplay.receiptVerb(for: saved), "Saved")
        XCTAssertEqual(VMDepsDisplay.receiptSubject(for: saved), "cargo, rustc")
        XCTAssertEqual(VMDepsDisplay.receiptMetaSummary(for: saved), "Space toolchain")

        let removalOnly = API.VMDependencyRequest(
            capability: "",
            chatId: "chat-1",
            createdAt: "2026-12-07T22:00:00Z",
            decisionScope: "space",
            flakeRef: "github:NixOS/nixpkgs/c555305170f8bdcc9d420912c04cdf3d6d61d08c",
            id: "req-2",
            kind: .spacePackages,
            packages: [],
            progress: API.VMDependencyProgress(),
            reason: "Remove unused ffmpeg",
            removePackages: ["ffmpeg"],
            repoKey: "",
            spaceId: "space-1",
            spaceName: "Vesper",
            state: .installed
        )
        XCTAssertEqual(VMDepsDisplay.receiptSubject(for: removalOnly), "space packages")
    }

    func testSpaceAutoDetectPromptIncludesReposAndExistingPackages() {
        let withRepos = VMDepsDisplay.spaceAutoDetectPrompt(
            spaceName: "Vesper",
            repoUrls: ["https://github.com/liamphmurphy/vesper.git"],
            existingPackages: ["cargo", "rustc"]
        )
        XCTAssertTrue(withRepos.contains("Vesper"))
        XCTAssertTrue(withRepos.contains("https://github.com/liamphmurphy/vesper.git"))
        XCTAssertTrue(withRepos.contains("propose_space_packages"))
        XCTAssertTrue(withRepos.contains("cargo, rustc"))

        let withoutRepos = VMDepsDisplay.spaceAutoDetectPrompt(
            spaceName: "Scratchpad",
            repoUrls: [],
            existingPackages: []
        )
        XCTAssertTrue(withoutRepos.contains("Scratchpad"))
        XCTAssertTrue(withoutRepos.contains("propose_space_packages"))
        XCTAssertFalse(withoutRepos.contains("Currently configured Space packages:"))
    }
}
