import XCTest
@testable import VesperCore

final class ShortcutsCatalogTests: XCTestCase {
    func testCatalogCoversExpectedSections() {
        let titles = KeyboardShortcutsCatalog.allSections.map(\.title)
        XCTAssertTrue(titles.contains("Global"))
        XCTAssertTrue(titles.contains("Palette"))
        XCTAssertTrue(titles.contains("Knowledge"))
        XCTAssertFalse(KeyboardShortcutsCatalog.allSections.contains { $0.items.isEmpty })
    }

    func testFilterMatchesSectionLabelAndKeys() {
        XCTAssertEqual(KeyboardShortcutsCatalog.filter(query: "   "), KeyboardShortcutsCatalog.allSections)

        let knowledge = KeyboardShortcutsCatalog.filter(query: "knowledge")
        XCTAssertEqual(knowledge.map(\.title), ["Knowledge"])

        let paletteMatches = KeyboardShortcutsCatalog.filter(query: "Attach to a chat")
        XCTAssertEqual(paletteMatches.first?.items.first?.keys, ["⌥", "↵"])

        let none = KeyboardShortcutsCatalog.filter(query: "definitely-nonexistent-shortcut")
        XCTAssertTrue(none.isEmpty)
    }

    func testWindowAndTabsShortcutsReflectHomeNewTabAndReopenMove() {
        let section = KeyboardShortcutsCatalog.allSections.first { $0.title == "Window & Tabs" }
        XCTAssertNotNil(section)
        let byLabel = Dictionary(uniqueKeysWithValues: (section?.items ?? []).map { ($0.label, $0.keys) })
        XCTAssertEqual(byLabel["New tab (Home)"], ["⌘", "T"])
        XCTAssertEqual(byLabel["New tab from current page"], ["⌘", "⇧", "T"])
        XCTAssertEqual(byLabel["Reopen closed tab"], ["⌘", "⌥", "T"])
    }
}
