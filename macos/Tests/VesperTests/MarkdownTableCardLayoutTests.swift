import AppKit
import SwiftUI
import Testing
import VesperCore
@testable import Vesper

/// Chat tables wrap long cells. Every row has to grow to fit its wrapped text, or the next row
/// draws on top of it.
@MainActor
@Suite("MarkdownTableCardLayout")
struct MarkdownTableCardLayoutTests {
    private let theme = ThemeTokens(mode: .dark)

    @Test("a row grows to fit a cell that wraps onto several lines")
    func wrappedCellGrowsItsRow() {
        let short = table(rows: [
            ["Apple events", "Re-reads a window.", "Only creates."],
            ["Apple reminders", "Full import.", "Only creates."],
            ["CalDAV", "Only on Sync.", "Nothing."],
        ])
        let long = table(rows: [
            ["Apple events", String(repeating: "Re-reads a window from 7 days back to 30 days ahead. ", count: 4), "Only creates."],
            ["Apple reminders", "Full import.", "Only creates."],
            ["CalDAV", "Only on Sync.", "Nothing."],
        ])

        let shortHeight = fittingHeight(short, presentation: .table)
        let longHeight = fittingHeight(long, presentation: .table)
        let lineHeight = NSFont.systemFont(ofSize: theme.contentPointSize(.chat) * 0.92).boundingRectForFont.height

        // The long cell is ~210 words of 320pt-capped column: well over three lines. Before the fix
        // the grid measured rows at their unwrapped one-line height, so both tables came out the same.
        #expect(longHeight - shortHeight > lineHeight * 3, "short \(shortHeight), long \(longHeight)")
    }

    @Test("a table too wide for the column shows as cards, and one that fits as a table")
    func tooWideFallsBackToCards() {
        let wide = MarkdownTable(
            alignments: Array(repeating: nil, count: 5),
            header: (1...5).map { [.text("Column \($0)")] },
            rows: [(1...5).map { [.text("A cell long enough to want a wide column \($0)")] }]
        )
        // Five columns can't shrink below ~870pt, so at 420pt they become cards.
        #expect(fittingHeight(wide, width: 420) == fittingHeight(wide, width: 420, presentation: .cards))
        #expect(fittingHeight(wide, width: 420) != fittingHeight(wide, width: 420, presentation: .table))

        let narrow = table(rows: [["Apple events", "Re-reads a window.", "Only creates."]])
        #expect(fittingHeight(narrow) == fittingHeight(narrow, presentation: .table))
    }

    private func table(rows: [[String]]) -> MarkdownTable {
        MarkdownTable(
            alignments: [nil, nil, nil],
            header: ["", "Into Vesper", "Back out"].prefix(rows.first?.count ?? 0).map { [.text($0)] },
            rows: rows.map { $0.map { [.text($0)] } }
        )
    }

    private func fittingHeight(
        _ table: MarkdownTable,
        width: CGFloat = 640,
        presentation: MarkdownTableCard.Presentation? = nil
    ) -> CGFloat {
        let root = MarkdownTableCard(
            table: table, textStyle: .chat, linkStates: [:], onLink: { _, _ in }, presentation: presentation
        )
            .frame(width: width, alignment: .topLeading)
            .fixedSize(horizontal: false, vertical: true)
            .environment(\.vesperTheme, theme)
        let host = NSHostingView(rootView: root)
        host.frame = NSRect(x: 0, y: 0, width: width, height: 800)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: width, height: 800),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        host.layoutSubtreeIfNeeded()
        return withExtendedLifetime(window) { host.fittingSize.height }
    }
}
