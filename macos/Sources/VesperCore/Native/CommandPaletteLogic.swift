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

extension ShWsCpTextPart {
    public var match: Bool { isMatch }

    public init(text: String, match: Bool) {
        self.init(text: text, isMatch: match)
    }
}
