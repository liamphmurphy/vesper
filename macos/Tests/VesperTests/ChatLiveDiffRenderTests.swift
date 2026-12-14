import AppKit
import SwiftUI
import Testing
import VesperCore
@testable import Vesper

/// Renders the live diff chip with its inline hunks offscreen (set `VESPER_UI_SNAPSHOT_DIR` to
/// keep the PNGs).
@MainActor
@Suite("ChatLiveDiffRender")
struct ChatLiveDiffRenderTests {
    private func call(_ seq: Int, id: String, tool: String, path: String, input: [String: JSONValue]) -> ChatRunEvent {
        var input = input
        input["file_path"] = .string(path)
        return ChatRunEvent(
            seq: seq, type: "tool_call", at: "2026-12-13T00:00:0\(seq)Z",
            payload: ["id": .string(id), "tool": .string(tool), "input": .object(input)]
        )
    }

    private func result(_ seq: Int, id: String, output: String) -> ChatRunEvent {
        ChatRunEvent(
            seq: seq, type: "tool_result", at: "2026-12-13T00:00:0\(seq)Z",
            payload: ["id": .string(id), "tool": .string("Edit"), "output": .string(output)]
        )
    }

    private var summary: ChatLiveDiffSummary {
        let leaseOld = """
            let now = Instant::now();
            if lease.expires_at < now {
                return Err(LeaseError::Expired);
            }
            lease.expires_at = now + LEASE_TTL;
            store.save(&lease)?;
        """
        let leaseNew = """
            let now = Instant::now();
            if lease.expires_at <= now + LEASE_GRACE {
                tracing::debug!(turn = %lease.turn_id, "lease near expiry");
                return Err(LeaseError::Expired);
            }
            lease.expires_at = now.max(lease.expires_at) + LEASE_TTL;
            lease.renewals += 1;
            store.save(&lease).await?;
        """
        let excerpt = leaseNew.split(separator: "\n", omittingEmptySubsequences: false)
            .enumerated()
            .map { "    \($0.offset + 41)\t\($0.element)" }
            .joined(separator: "\n")
        return ChatLiveDiffSummary.fold(events: [
            call(1, id: "a", tool: "Write", path: "/w/docs/dev/LEASES.md", input: [
                "content": .string("# Turn leases\n\nA node renews its lease every 10s while a turn runs.\n"),
            ]),
            call(2, id: "b", tool: "Edit", path: "/w/rust/crates/vesper-node/src/link.rs", input: [
                "old_string": .string("    self.executor.run(spec).await;"),
                "new_string": .string("    let lease = self.leases.acquire(&spec.turn_id).await;\n    self.executor.run(spec).await;\n    lease.release().await;"),
            ]),
            call(3, id: "c", tool: "Edit", path: "/w/rust/crates/vesper-node/src/node_lease.rs", input: [
                "old_string": .string(leaseOld),
                "new_string": .string(leaseNew),
            ]),
            result(4, id: "c", output: "The file has been updated. Here's the result of running `cat -n`:\n\(excerpt)"),
        ], workspacePath: "/w")
    }

    private func render(_ mode: ColorMode, name: String, initiallyExpanded: Bool = true) throws {
        let theme = ThemeTokens(mode: mode)
        let size = NSSize(width: 600, height: 420)
        let host = NSHostingView(rootView: ChatLiveDiffChipView(
            summary: summary,
            live: false,
            initiallyExpanded: initiallyExpanded
        )
            .padding(16)
            .frame(width: size.width, height: size.height, alignment: .topLeading)
            .background(theme.palette.background)
            .foregroundStyle(theme.palette.text)
            .environment(\.vesperTheme, theme)
            .environment(\.colorScheme, mode == .dark ? .dark : .light))
        host.frame = NSRect(origin: .zero, size: size)
        let window = NSWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.3))

        let rep = try #require(host.bitmapImageRepForCachingDisplay(in: host.bounds))
        host.cacheDisplay(in: host.bounds, to: rep)
        var colors = Set<UInt32>()
        for x in stride(from: 0, to: rep.pixelsWide, by: 3) {
            for y in stride(from: 0, to: rep.pixelsHigh, by: 3) {
                if let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) {
                    colors.insert(UInt32(c.redComponent * 255) << 16 | UInt32(c.greenComponent * 255) << 8 | UInt32(c.blueComponent * 255))
                }
            }
        }
        #expect(colors.count > 8, "the live diff chip is blank")

        if let dir = ProcessInfo.processInfo.environment["VESPER_UI_SNAPSHOT_DIR"], !dir.isEmpty {
            let url = URL(fileURLWithPath: dir, isDirectory: true)
            try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
            let png = try #require(rep.representation(using: .png, properties: [:]))
            try png.write(to: url.appendingPathComponent(name))
        }
    }

    @Test func summaryOpensLatestFileWithNumberedHunk() {
        let s = summary
        #expect(s.files.map(\.fileName) == ["LEASES.md", "link.rs", "node_lease.rs"])
        #expect(s.latestFile?.hunks.first?.lines.first?.lineNumber == 41)
        #expect(s.files.first?.isNewFile == true)
    }

    @Test func diffCacheReusesFoldAcrossNonEditEventsAndSwitchesOnExpand() {
        ChatLiveTurn.clearDiffCache()
        let edit = call(1, id: "e1", tool: "Edit", path: "/w/a.rs", input: [
            "old_string": .string("let x = 1;"),
            "new_string": .string("let x = 2;"),
        ])
        let noise = ChatRunEvent(
            seq: 2, type: "tool_call", at: "2026-12-13T00:00:02Z",
            payload: ["id": .string("b1"), "tool": .string("Bash"), "input": .object(["command": .string("cargo check")])]
        )
        let res = result(3, id: "e1", output: "    10\tlet x = 2;")

        let collapsed = ChatLiveTurn.diffSummary(events: [edit], workspacePath: "/w", includeHunks: false)
        #expect(collapsed.additions == 1)
        #expect(collapsed.deletions == 1)
        #expect(collapsed.files.first?.hunks.isEmpty == true)
        #expect(ChatLiveTurn.diffFoldCount == 1)

        // Adding non-edit events and tool_results while collapsed hits cache without re-folding.
        let collapsedAgain = ChatLiveTurn.diffSummary(events: [edit, noise, res], workspacePath: "/w", includeHunks: false)
        #expect(collapsedAgain == collapsed)
        #expect(ChatLiveTurn.diffFoldCount == 1)

        // Expanding triggers a single fold with hunks, then subsequent redraws hit cache.
        let expanded = ChatLiveTurn.diffSummary(events: [edit, noise, res], workspacePath: "/w", includeHunks: true)
        #expect(expanded.files.first?.hunks.first?.lines.first?.lineNumber == 10)
        #expect(ChatLiveTurn.diffFoldCount == 2)
        _ = ChatLiveTurn.diffSummary(events: [edit, noise, res], workspacePath: "/w", includeHunks: true)
        #expect(ChatLiveTurn.diffFoldCount == 2)
    }

    @Test func rendersCollapsedByDefault() throws { try render(.light, name: "live-diff-chip-collapsed.png", initiallyExpanded: false) }
    @Test func rendersLight() throws { try render(.light, name: "live-diff-chip-light.png") }
    @Test func rendersDark() throws { try render(.dark, name: "live-diff-chip-dark.png") }
}
