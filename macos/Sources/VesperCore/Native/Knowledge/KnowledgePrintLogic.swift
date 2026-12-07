import Foundation
import VesperClient

/// A paper style the `/print/knowledge/<id>` route renders (`web/lib/knowledge-print.ts`).
public enum KnowledgePrintStyle: String, CaseIterable, Sendable {
    case clean, editorial, compact, technical

    private struct StyleRequest: Encodable {
        let style: String
    }

    private struct StyleMetaResponse: Decodable {
        let label: String
        let icon: String
    }

    private var meta: StyleMetaResponse {
        let json = knCoreCall(
            op: "print.style_meta",
            inputJson: RustBridge.encode(StyleRequest(style: rawValue))
        )
        return RustBridge.decode(StyleMetaResponse.self, from: json)
            ?? StyleMetaResponse(label: rawValue.capitalized, icon: "artifacts")
    }

    public var label: String { meta.label }

    /// A `SidebarIcons` name, matching the web menu's icons.
    public var icon: String { meta.icon }
}

/// The Knowledge page "Print or save as PDF" submenu: one item per paper style, which opens the
/// page's print route, and Ask a Persona, which drafts a `render_pdf` request in the page's chat.
public enum KnowledgePrintLogic {
    public static let menuItemId = "page.print"
    public static let askPersonaItemId = "page.print.ask-persona"

    private struct StyleRequest: Encodable {
        let style: String
    }

    private struct MenuItemIdRequest: Encodable {
        let id: String
    }

    private struct PrintPathRequest: Encodable {
        let page_id: String
        let style: String
    }

    private struct PersonaPromptRequest: Encodable {
        let path: String?
        let title: String
    }

    private struct StringResponse: Decodable {
        let value: String
    }

    private struct OptStringResponse: Decodable {
        let value: String?
    }

    public static func styleItemId(_ style: KnowledgePrintStyle) -> String {
        let json = knCoreCall(
            op: "print.style_item_id",
            inputJson: RustBridge.encode(StyleRequest(style: style.rawValue))
        )
        return RustBridge.decode(StringResponse.self, from: json)?.value ?? "page.print.style:\(style.rawValue)"
    }

    public static func style(fromMenuItemId id: String) -> KnowledgePrintStyle? {
        let json = knCoreCall(
            op: "print.style_from_menu_item_id",
            inputJson: RustBridge.encode(MenuItemIdRequest(id: id))
        )
        return RustBridge.decode(OptStringResponse.self, from: json)?.value.flatMap(KnowledgePrintStyle.init(rawValue:))
    }

    public static func menuItem() -> MenuItem {
        let json = knCoreCall(op: "print.menu_item", inputJson: "{}")
        return RustBridge.decode(MenuItem.self, from: json)
            ?? MenuItem(id: menuItemId, label: "Print or save as PDF", icon: "printer", children: [])
    }

    public static func printPath(pageId: String, style: KnowledgePrintStyle) -> String {
        let json = knCoreCall(
            op: "print.print_path",
            inputJson: RustBridge.encode(PrintPathRequest(page_id: pageId, style: style.rawValue))
        )
        return RustBridge.decode(StringResponse.self, from: json)?.value ?? "/print/knowledge/\(pageId)?style=\(style.rawValue)"
    }

    /// The composer draft for Ask a Persona; it links the page by path so the persona can read it.
    public static func personaPdfPrompt(path: String?, title: String) -> String {
        let json = knCoreCall(
            op: "print.persona_pdf_prompt",
            inputJson: RustBridge.encode(PersonaPromptRequest(path: path, title: title))
        )
        return RustBridge.decode(StringResponse.self, from: json)?.value ?? ""
    }
}
