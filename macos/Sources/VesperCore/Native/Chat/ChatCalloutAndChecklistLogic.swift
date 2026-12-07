import Foundation
import VesperClient

// MARK: - Callout / Admonition Blocks (LAZYAGENTS-322)

public enum ChatCalloutKind: String, Sendable, Equatable, Hashable, CaseIterable {
    case note
    case tip
    case warning
    case caveat
    case conflict

    public var defaultTitle: String {
        switch self {
        case .note: "Note"
        case .tip: "Tip"
        case .warning: "Warning"
        case .caveat: "Caveat"
        case .conflict: "Conflict"
        }
    }

    public var systemImage: String {
        switch self {
        case .note: "info.circle.fill"
        case .tip: "lightbulb.fill"
        case .warning: "exclamationmark.triangle.fill"
        case .caveat: "exclamationmark.circle.fill"
        case .conflict: "bolt.trianglebadge.exclamationmark.fill"
        }
    }

    public static func from(rawType: String) -> ChatCalloutKind {
        switch rawType.lowercased() {
        case "note", "info": return .note
        case "tip", "hint", "important": return .tip
        case "warning", "caution", "attention": return .warning
        case "caveat": return .caveat
        case "conflict", "contradiction", "danger": return .conflict
        default: return .note
        }
    }
}

public struct ChatCalloutBlock: Sendable, Equatable, Hashable {
    public var kind: ChatCalloutKind
    public var rawType: String
    public var title: String
    public var body: String
    public var collapsible: Bool
    public var defaultCollapsed: Bool

    public init(
        kind: ChatCalloutKind,
        rawType: String,
        title: String,
        body: String,
        collapsible: Bool = false,
        defaultCollapsed: Bool = false
    ) {
        self.kind = kind
        self.rawType = rawType
        self.title = title
        self.body = body
        self.collapsible = collapsible
        self.defaultCollapsed = defaultCollapsed
    }

    /// Parses a callout header line such as `> [!warning]- Careful here`.
    /// Returns nil for ordinary blockquotes.
    /// Parsed by the Rust core (`rich_blocks/cards/callout_checklist.rs`).
    public static func parseHeader(_ line: String) -> (kind: ChatCalloutKind, rawType: String, title: String, collapsible: Bool, defaultCollapsed: Bool)? {
        guard let header = parseRbCalloutHeader(line: line) else { return nil }
        return (
            kind: calloutKind(from: header.kind),
            rawType: header.rawType,
            title: header.title,
            collapsible: header.collapsible,
            defaultCollapsed: header.defaultCollapsed
        )
    }

    /// Strips a leading `>` (with optional single following space) from a blockquote line.
    /// Implemented in the Rust core (`rich_blocks/cards/callout_checklist.rs`).
    public static func stripBlockquotePrefix(_ line: String) -> String? {
        rbStripBlockquotePrefix(line: line)
    }

    private static func calloutKind(from kind: RbCalloutKind) -> ChatCalloutKind {
        switch kind {
        case .note: return .note
        case .tip: return .tip
        case .warning: return .warning
        case .caveat: return .caveat
        case .conflict: return .conflict
        }
    }
}

// MARK: - Interactive Checklists (LAZYAGENTS-324)

public struct ChatChecklistItem: Sendable, Equatable, Hashable, Identifiable {
    /// 0-based index across all task-list items in the message outside fenced code blocks,
    /// matching `server/internal/runs/chat_checklists.go`.
    public var index: Int
    public var defaultChecked: Bool
    public var indentLevel: Int
    public var text: String

    public var id: Int { index }

    public init(index: Int, defaultChecked: Bool, indentLevel: Int = 0, text: String) {
        self.index = index
        self.defaultChecked = defaultChecked
        self.indentLevel = indentLevel
        self.text = text
    }
}

public struct ChatChecklistBlock: Sendable, Equatable, Hashable {
    public var items: [ChatChecklistItem]

    public init(items: [ChatChecklistItem]) {
        self.items = items
    }

    public func isChecked(_ item: ChatChecklistItem, state: [String: Bool]?) -> Bool {
        if let override = state?[String(item.index)] {
            return override
        }
        return item.defaultChecked
    }

    public func completedCount(state: [String: Bool]?) -> Int {
        items.filter { isChecked($0, state: state) }.count
    }

    /// Matches a GFM task-list line such as `- [ ] Do thing`, `  * [x] Done`, `1. [ ] Step`.
    /// Parsed by the Rust core (`rich_blocks/cards/callout_checklist.rs`).
    public static func parseTaskLine(_ line: String) -> (indentLevel: Int, checked: Bool, text: String)? {
        guard let task = parseRbChecklistTaskLine(line: line) else { return nil }
        return (indentLevel: Int(task.indentLevel), checked: task.checked, text: task.text)
    }
}
