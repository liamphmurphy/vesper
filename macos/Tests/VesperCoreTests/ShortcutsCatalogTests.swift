import XCTest
@testable import VesperCore

final class ShortcutsCatalogTests: XCTestCase {
    func testCatalogCoversExpectedSections() {
        let titles = KeyboardShortcutsCatalog.allSections.map(\.title)
        XCTAssertTrue(titles.contains("Global"))
        XCTAssertTrue(titles.contains("Palette"))
        XCTAssertTrue(titles.contains("Knowledge"))
        XCTAssertTrue(titles.contains("Mission Control"))
        XCTAssertTrue(titles.contains("Mail"))
        XCTAssertFalse(KeyboardShortcutsCatalog.allSections.contains { $0.items.isEmpty })
    }

    func testMissionControlMailAndGlobalShortcutsStaySynced() {
        let mission = KeyboardShortcutsCatalog.allSections.first { $0.title == "Mission Control" }
        XCTAssertEqual(mission?.items.first(where: { $0.label == "Open Mission Control" })?.keys, ["⌘", "0"])
        XCTAssertEqual(mission?.items.first(where: { $0.label == "Approve selected item" })?.keys, ["A"])

        let mail = KeyboardShortcutsCatalog.allSections.first { $0.title == "Mail" }
        let mailByLabel = Dictionary(uniqueKeysWithValues: (mail?.items ?? []).map { ($0.label, $0.keys) })
        XCTAssertEqual(mailByLabel["Archive message"], ["E"])
        XCTAssertEqual(mailByLabel["Snooze thread"], ["S"])
        XCTAssertEqual(mailByLabel["Mark waiting for reply"], ["W"])

        let global = KeyboardShortcutsCatalog.allSections.first { $0.title == "Global" }
        let globalByLabel = Dictionary(uniqueKeysWithValues: (global?.items ?? []).map { ($0.label, $0.keys) })
        XCTAssertEqual(globalByLabel["Quick Capture (system-wide default)"], ["⌥", "⇧", "Space"])
        XCTAssertEqual(globalByLabel["Screenshot to Chat (system-wide default)"], ["⌥", "⇧", "S"])

        let chat = KeyboardShortcutsCatalog.allSections.first { $0.title == "Chat" }
        XCTAssertEqual(chat?.items.first(where: { $0.label == "Send message" })?.keys, ["⌘", "↵"])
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
