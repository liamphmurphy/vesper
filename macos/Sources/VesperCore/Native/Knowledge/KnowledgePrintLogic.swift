import Foundation
import VesperClient

/// A paper style the `/print/knowledge/<id>` route renders (`web/lib/knowledge-print.ts`).
public typealias KnowledgePrintStyle = KnPrintStyle

extension KnPrintStyle: CaseIterable, RawRepresentable {
    public static var allCases: [KnPrintStyle] {
        [.clean, .editorial, .compact, .technical]
    }

    public var rawValue: String {
        switch self {
        case .clean: "clean"
        case .editorial: "editorial"
        case .compact: "compact"
        case .technical: "technical"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "clean": self = .clean
        case "editorial": self = .editorial
        case "compact": self = .compact
        case "technical": self = .technical
        default: return nil
        }
    }

    public var label: String { knPrintStyleMeta(style: self).label }

    /// A `SidebarIcons` name, matching the web menu's icons.
    public var icon: String { knPrintStyleMeta(style: self).icon }
}

/// The Knowledge page "Print or save as PDF" submenu: one item per paper style, which opens the
/// page's print route, and Ask a Persona, which drafts a `render_pdf` request in the page's chat.
public enum KnowledgePrintLogic {
    public static let menuItemId = "page.print"
    public static let askPersonaItemId = "page.print.ask-persona"

    public static func styleItemId(_ style: KnowledgePrintStyle) -> String {
        knPrintStyleItemId(style: style)
    }

    public static func style(fromMenuItemId id: String) -> KnowledgePrintStyle? {
        knPrintStyleFromMenuItemId(id: id)
    }

    public static func menuItem() -> MenuItem {
        let item = knPrintMenuItem()
        return MenuItem(
            id: item.id,
            label: item.label,
            icon: item.icon,
            children: item.children.map {
                MenuItem(id: $0.id, label: $0.label, icon: $0.icon, separator: $0.separator)
            }
        )
    }

    public static func printPath(pageId: String, style: KnowledgePrintStyle) -> String {
        knPrintPath(pageId: pageId, style: style)
    }

    /// The composer draft for Ask a Persona; it links the page by path so the persona can read it.
    public static func personaPdfPrompt(path: String?, title: String) -> String {
        knPrintPersonaPdfPrompt(path: path, title: title)
    }
}
