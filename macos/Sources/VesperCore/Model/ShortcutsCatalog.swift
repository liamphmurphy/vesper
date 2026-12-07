import Foundation
import VesperClient

public typealias ShortcutEntry = ShNavShortcutEntry

extension ShNavShortcutEntry: Identifiable {
    public var id: String { "\(sectionId):\(label)" }
}

public typealias ShortcutSection = ShNavShortcutSection

extension ShNavShortcutSection: Identifiable {
    public var id: String { title }

    public init(title: String, items: [(String, [String])]) {
        self.init(
            title: title,
            items: items.map { ShortcutEntry(sectionId: title, label: $0.0, keys: $0.1) }
        )
    }

    public init(title: String, entries: [ShortcutEntry]) {
        self.init(title: title, items: entries)
    }
}

/// Keyboard shortcut reference shown in the native Shortcuts window (Help › Keyboard Shortcuts, `?` / `⌘/`).
/// Backed by the Rust core (`shell/nav/shortcuts_catalog.rs`).
public enum KeyboardShortcutsCatalog: Sendable {
    public static let allSections: [ShortcutSection] = shNavShortcutsAllSections()

    public static func filter(_ sections: [ShortcutSection] = allSections, query: String) -> [ShortcutSection] {
        shNavShortcutsFilter(sections: sections, query: query)
    }
}
