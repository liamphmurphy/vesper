import Foundation
import VesperClient

// MARK: - Searchable Types

/// A searchable item type in the command palette: a filter chip (or More menu entry),
/// an `is:` filter token, and the `/search` kinds it maps to.
extension CommandPaletteType: Identifiable {
    public var id: String { rawValue }
    public var label: String {
        switch self {
        case .page: "Pages"
        case .chat: "Chats"
        case .people: "People"
        case .memory: "Memories"
        case .canvas: "Canvases"
        case .course: "Courses"
        case .space: "Spaces"
        case .workflow: "Workflows"
        case .library: "Library"
        case .scheduled: "Scheduled"
        case .artifact: "Artifacts"
        case .app: "Apps"
        }
    }
    public var noun: String {
        switch self {
        case .page: "pages"
        case .chat: "chats"
        case .people: "people"
        case .memory: "memories"
        case .canvas: "canvases"
        case .course: "courses"
        case .space: "spaces"
        case .workflow: "workflows"
        case .library: "Library items"
        case .scheduled: "scheduled tasks"
        case .artifact: "artifacts"
        case .app: "apps"
        }
    }
    public var token: String { "is:\(rawValue)" }
    public var sfSymbol: String {
        switch self {
        case .page: "doc.text"
        case .chat: "bubble.left"
        case .people: "person.2"
        case .memory: "bookmark"
        case .canvas: "pencil.and.outline"
        case .course: "graduationcap"
        case .space: "folder"
        case .workflow: "point.3.connected.trianglepath.dotted"
        case .library: "books.vertical"
        case .scheduled: "clock"
        case .artifact: "doc.richtext"
        case .app: "square.grid.2x2"
        }
    }
}

// MARK: - Filter, Query & Link Models

public typealias CommandPaletteLink = ShWsCpLink

public struct CommandPaletteRankedGroup<Item> {
    public var type: CommandPaletteType
    public var items: [Item]
    public var total: Int
    public var more: Int

    public init(type: CommandPaletteType, items: [Item], total: Int, more: Int) {
        self.type = type
        self.items = items
        self.total = total
        self.more = more
    }
}

extension CommandPaletteRankedGroup: Sendable where Item: Sendable {}

// MARK: - Core Logic

/// Backed by Rust core (`shell/workspace/command_palette.rs`).
public enum CommandPaletteLogic {
    public static let maxRecent = 8

    // MARK: - Recents

    public static func parseRecent(data: Data?) -> [CommandPaletteLink] {
        guard let data, let decoded = try? JSONDecoder().decode([CommandPaletteLink].self, from: data) else {
            return []
        }
        return Array(decoded.filter { $0.href.hasPrefix("/") && !$0.title.isEmpty }.prefix(maxRecent))
    }
}

extension ShWsCpTextPart {
    public var match: Bool { isMatch }

    public init(text: String, match: Bool) {
        self.init(text: text, isMatch: match)
    }
}

extension ShWsCpLink: Identifiable, Codable {
    private enum CodingKeys: String, CodingKey {
        case id, title, meta, href, kind, status
    }

    public init(id: String, title: String, meta: String? = nil, href: String, kind: String) {
        self.init(id: id, title: title, meta: meta, href: href, kind: kind, status: nil)
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            id: try c.decode(String.self, forKey: .id),
            title: try c.decode(String.self, forKey: .title),
            meta: try c.decodeIfPresent(String.self, forKey: .meta),
            href: try c.decode(String.self, forKey: .href),
            kind: try c.decode(String.self, forKey: .kind),
            status: try c.decodeIfPresent(String.self, forKey: .status)
        )
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(id, forKey: .id)
        try c.encode(title, forKey: .title)
        try c.encodeIfPresent(meta, forKey: .meta)
        try c.encode(href, forKey: .href)
        try c.encode(kind, forKey: .kind)
        try c.encodeIfPresent(status, forKey: .status)
    }
}

extension ShWsCpMessageMatch: Identifiable {}

extension ShWsCpChatMatch: Identifiable {
    public init(
        id: String,
        title: String,
        href: String,
        persona: String? = nil,
        at: String? = nil,
        score: Double,
        titled: Bool
    ) {
        self.init(id: id, title: title, href: href, persona: persona, at: at, score: score, titled: titled, messages: [])
    }
}

extension ShWsCpFacet: Identifiable {
    public var id: String { value }
}
