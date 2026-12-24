import Foundation
import VesperClient

// MARK: - Callout / Admonition Blocks (LAZYAGENTS-322)

public typealias ChatCalloutKind = RbCalloutKind

extension RbCalloutKind {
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
}

// MARK: - Interactive Checklists (LAZYAGENTS-324)

extension ChatChecklistItem: Identifiable {
    public var id: Int { index }
}

extension ChatChecklistBlock {
    public func isChecked(_ item: ChatChecklistItem, state: [String: Bool]?) -> Bool {
        if let override = state?[String(item.index)] {
            return override
        }
        return item.defaultChecked
    }
    public func completedCount(state: [String: Bool]?) -> Int {
        items.filter { isChecked($0, state: state) }.count
    }
}
