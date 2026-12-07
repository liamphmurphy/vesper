import Foundation
import VesperClient

public struct ShortcutEntry: Sendable, Hashable, Identifiable {
    public var id: String { "\(sectionId):\(label)" }
    public let sectionId: String
    public let label: String
    public let keys: [String]

    public init(sectionId: String, label: String, keys: [String]) {
        self.sectionId = sectionId
        self.label = label
        self.keys = keys
    }
}

public struct ShortcutSection: Sendable, Hashable, Identifiable {
    public var id: String { title }
    public let title: String
    public let items: [ShortcutEntry]

    public init(title: String, items: [(String, [String])]) {
        self.title = title
        self.items = items.map { ShortcutEntry(sectionId: title, label: $0.0, keys: $0.1) }
    }

    public init(title: String, entries: [ShortcutEntry]) {
        self.title = title
        self.items = entries
    }
}

/// Keyboard shortcut reference shown in the native Shortcuts window (Help › Keyboard Shortcuts, `?` / `⌘/`).
/// Backed by the Rust core (`shell/nav/shortcuts_catalog.rs`).
public enum KeyboardShortcutsCatalog: Sendable {
    public static let allSections: [ShortcutSection] = shNavShortcutsAllSections().map { sec in
        ShortcutSection(
            title: sec.title,
            entries: sec.items.map { ShortcutEntry(sectionId: $0.sectionId, label: $0.label, keys: $0.keys) }
        )
    }

    public static func filter(_ sections: [ShortcutSection] = allSections, query: String) -> [ShortcutSection] {
        let rustSections = sections.map { sec in
            ShNavShortcutSection(
                title: sec.title,
                items: sec.items.map { ShNavShortcutEntry(sectionId: $0.sectionId, label: $0.label, keys: $0.keys) }
            )
        }
        return shNavShortcutsFilter(sections: rustSections, query: query).map { sec in
            ShortcutSection(
                title: sec.title,
                entries: sec.items.map { ShortcutEntry(sectionId: $0.sectionId, label: $0.label, keys: $0.keys) }
            )
        }
    }
}
