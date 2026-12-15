import Foundation
import VesperClient

/// A markdown heading discovered in a Knowledge page for the right-rail Outline inspector.
extension KnowledgeOutlineHeading: Identifiable {
    public var id: String { "\(index):\(text)" }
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

    /// Extracts ordered headings across prose segments, skipping headings inside fenced code blocks.
    public static func extractHeadings(from segments: [KnowledgeDocumentSegment]) -> [KnowledgeOutlineHeading] {
        var proseSegs: [KlProseSegmentInput] = []
        for (segIdx, segment) in segments.enumerated() {
            if case .prose(let prose) = segment {
                proseSegs.append(KlProseSegmentInput(segmentIndex: Int64(segIdx), text: prose.text))
            }
        }
        return klInspectorExtractHeadings(segments: proseSegs)
    }

    public static func extractHeadings(from markdown: String) -> [KnowledgeOutlineHeading] {
        extractHeadings(from: KnowledgeEditorDocument(markdown: markdown).segments)
    }

    /// Parses the leading heading index from an outline row id (`"<index>:<text>"`).
    public static func parseHeadingIndex(from itemId: String) -> Int? {
        klInspectorParseHeadingIndex(itemId: itemId).map(Int.init)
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
        let sec = klInspectorBuildOutline(headings: headings)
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

        let spec = klInspectorBuildTabs(
            isPage: isPage,
            showOutline: showOutline,
            pendingReviews: UInt32(max(0, pendingReviews)),
            activeTabId: activeTabId
        )
        let outlineSections = showOutline ? buildOutlineSections(headings: headings) : nil
        let tabs: [InspectorTab] = spec.tabs.map { t in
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
            activeTabId: spec.activeTabId,
            tabs: tabs
        )
    }
}
