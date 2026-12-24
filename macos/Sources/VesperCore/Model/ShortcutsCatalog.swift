import Foundation
import VesperClient

public typealias ShortcutEntry = ShNavShortcutEntry

extension ShNavShortcutEntry: Identifiable {
    public var id: String { "\(sectionId):\(label)" }
}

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

