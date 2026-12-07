import Foundation
import VesperClient

/// A markdown heading discovered in a Knowledge page for the right-rail Outline inspector.
public struct KnowledgeOutlineHeading: Sendable, Equatable, Hashable, Identifiable, Codable {
    public var id: String { "\(index):\(text)" }
    public var index: Int
    public var level: Int
    public var text: String
    public var segmentIndex: Int
    public var utf16Location: Int
    public var utf16Length: Int

    public init(
        index: Int,
        level: Int,
        text: String,
        segmentIndex: Int,
        utf16Location: Int,
        utf16Length: Int
    ) {
        self.index = index
        self.level = level
        self.text = text
        self.segmentIndex = segmentIndex
        self.utf16Location = utf16Location
        self.utf16Length = utf16Length
    }
}

/// Pure right-rail / inspector model builders for the native Knowledge screen.
/// Business logic is delegated to Rust (`domains::knowledge::panels::inspector`).
public enum KnowledgeInspectorLogic {
    public static let modelId = "knowledge"
    public static let chatTabId = "chat"
    public static let outlineTabId = "outline"
    public static let linksTabId = "links"
    public static let propertiesTabId = "properties"
    public static let queryTabId = "query"
    public static let historyTabId = "history"
    public static let reviewsTabId = "reviews"
    public static let relatedTabId = "related"
    public static let jumpHeadingActionId = "jump_heading"

    public static let customNativeTabIds: Set<String> = [
        linksTabId,
        propertiesTabId,
        queryTabId,
        historyTabId,
        reviewsTabId,
    ]

    private struct ProseSegDTO: Encodable { let segmentIndex: Int; let text: String }
    private struct ExtractReq: Encodable { let segments: [ProseSegDTO] }
    private struct ParseIdxReq: Encodable { let itemId: String }
    private struct ParseIdxRes: Decodable { let index: Int? }
    private struct BuildOutlineReq: Encodable { let headings: [KnowledgeOutlineHeading] }
    private struct OutlineRowDTO: Decodable { let id: String; let title: String; let trailing: String }
    private struct OutlineSecDTO: Decodable {
        let id: String; let title: String; let aside: String?; let emptyText: String?; let rows: [OutlineRowDTO]
    }
    private struct ScreenLabelReq: Encodable { let kind: String; let startKind: String?; let folder: String? }
    private struct LabelRes: Decodable { let label: String }
    private struct ChatIdReq: Encodable { let payloadJson: String? }
    private struct ChatIdRes: Decodable { let chatId: String? }
    private struct BuildTabsReq: Encodable {
        let isPage: Bool; let showOutline: Bool; let pendingReviews: Int; let activeTabId: String
    }
    private struct TabSpecDTO: Decodable { let id: String; let label: String; let icon: String; let unread: Bool? }
    private struct TabsModelDTO: Decodable { let activeTabId: String; let tabs: [TabSpecDTO] }

    /// Extracts ordered headings across prose segments, skipping headings inside fenced code blocks.
    public static func extractHeadings(from segments: [KnowledgeDocumentSegment]) -> [KnowledgeOutlineHeading] {
        var proseSegs: [ProseSegDTO] = []
        for (segIdx, segment) in segments.enumerated() {
            if case .prose(let prose) = segment {
                proseSegs.append(ProseSegDTO(segmentIndex: segIdx, text: prose.text))
            }
        }
        let json = knPanelsCall(
            op: "inspector.extract_headings",
            inputJson: RustBridge.encode(ExtractReq(segments: proseSegs))
        )
        return RustBridge.decode([KnowledgeOutlineHeading].self, from: json, fallback: [])
    }

    public static func extractHeadings(from markdown: String) -> [KnowledgeOutlineHeading] {
        extractHeadings(from: KnowledgeEditorDocument(markdown: markdown).segments)
    }

    /// Parses the leading heading index from an outline row id (`"<index>:<text>"`).
    public static func parseHeadingIndex(from itemId: String) -> Int? {
        let json = knPanelsCall(
            op: "inspector.parse_heading_index",
            inputJson: RustBridge.encode(ParseIdxReq(itemId: itemId))
        )
        return RustBridge.decode(ParseIdxRes.self, from: json)?.index
    }

    /// True when the page renders in the native markdown editor and supports a live heading outline.
    public static func supportsMarkdownOutline(page: KnowledgePage?, query: [String: String] = [:]) -> Bool {
        guard let page else { return true }
        let target = KnowledgeShellLogic.editorTarget(for: page, query: query)
        switch target {
        case .sheet, .deck, .design, .pdf:
            return false
        case .hostedPage:
            if page.kind == .document, let canvasId = page.canvasId, !canvasId.isEmpty {
                return false
            }
            return true
        }
    }

    /// Builds declarative `InspectorSection`s for the Outline tab, matching the web Knowledge outline format.
    public static func buildOutlineSections(headings: [KnowledgeOutlineHeading]) -> [InspectorSection] {
        let json = knPanelsCall(
            op: "inspector.build_outline",
            inputJson: RustBridge.encode(BuildOutlineReq(headings: headings))
        )
        guard let sec = RustBridge.decode(OutlineSecDTO.self, from: json) else {
            return []
        }
        if sec.rows.isEmpty {
            return [
                InspectorSection(
                    id: sec.id,
                    title: sec.title,
                    emptyText: sec.emptyText,
                    items: []
                )
            ]
        }
        let rows = sec.rows.map { NavItem(id: $0.id, title: $0.title, trailing: $0.trailing) }
        return [
            InspectorSection(
                id: sec.id,
                title: sec.title,
                aside: sec.aside,
                items: [
                    InspectorItem(
                        id: "headings",
                        kind: .list,
                        actionId: jumpHeadingActionId,
                        rows: rows
                    )
                ]
            )
        ]
    }

    /// Human-readable Knowledge screen label passed to `knowledge.chat` when not viewing a specific page.
    public static func screenLabel(for destination: KnowledgeDestination) -> String {
        let req: ScreenLabelReq
        switch destination {
        case .home: req = ScreenLabelReq(kind: "home", startKind: nil, folder: nil)
        case .graph: req = ScreenLabelReq(kind: "graph", startKind: nil, folder: nil)
        case .connect: req = ScreenLabelReq(kind: "connect", startKind: nil, folder: nil)
        case .search: req = ScreenLabelReq(kind: "search", startKind: nil, folder: nil)
        case .start(let kind):
            let sk: String = switch kind {
            case .document: "document"
            case .sheet: "sheet"
            case .deck: "deck"
            case .design: "design"
            }
            req = ScreenLabelReq(kind: "start", startKind: sk, folder: nil)
        case .page: req = ScreenLabelReq(kind: "page", startKind: nil, folder: nil)
        case .base: req = ScreenLabelReq(kind: "base", startKind: nil, folder: nil)
        case .folderBase(let folder): req = ScreenLabelReq(kind: "folderBase", startKind: nil, folder: folder)
        case .legacyWiki: req = ScreenLabelReq(kind: "legacyWiki", startKind: nil, folder: nil)
        case .attachment: req = ScreenLabelReq(kind: "attachment", startKind: nil, folder: nil)
        }
        let json = knPanelsCall(op: "inspector.screen_label", inputJson: RustBridge.encode(req))
        return RustBridge.decode(LabelRes.self, from: json)?.label ?? "Home"
    }

    /// Parses the `chatId` carried by `knowledge.chat`'s `generalChat` panel event payload.
    public static func parseGeneralChatId(from payloadJson: String?) -> String? {
        let json = knPanelsCall(
            op: "inspector.parse_general_chat_id",
            inputJson: RustBridge.encode(ChatIdReq(payloadJson: payloadJson))
        )
        return RustBridge.decode(ChatIdRes.self, from: json)?.chatId
    }

    /// Builds the complete `InspectorModel` for the current Knowledge destination.
    public static func buildInspectorModel(
        destination: KnowledgeDestination,
        loadedPage: KnowledgePage?,
        headings: [KnowledgeOutlineHeading],
        query: [String: String] = [:],
        generalChatId: String? = nil,
        open: Bool,
        activeTabId: String
    ) -> InspectorModel {
        let isPage: Bool
        if case .page = destination { isPage = true } else { isPage = false }
        let showOutline = isPage ? supportsMarkdownOutline(page: loadedPage, query: query) : false
        let pendingReviews = isPage ? (loadedPage.map { page in
            KnowledgePanelsLogic.pendingChanges(in: page).filter { !$0.isStale }.count
        } ?? 0) : 0

        let req = BuildTabsReq(
            isPage: isPage,
            showOutline: showOutline,
            pendingReviews: pendingReviews,
            activeTabId: activeTabId
        )
        let json = knPanelsCall(op: "inspector.build_tabs", inputJson: RustBridge.encode(req))
        let spec = RustBridge.decode(TabsModelDTO.self, from: json)
        let outlineSections = showOutline ? buildOutlineSections(headings: headings) : nil
        let tabs: [InspectorTab] = (spec?.tabs ?? []).map { t in
            InspectorTab(
                id: t.id,
                label: t.label,
                icon: t.icon,
                kind: .native,
                width: .regular,
                unread: t.unread,
                sections: t.id == outlineTabId ? outlineSections : nil
            )
        }
        return InspectorModel(
            id: modelId,
            open: open,
            activeTabId: spec?.activeTabId ?? chatTabId,
            tabs: tabs
        )
    }
}
