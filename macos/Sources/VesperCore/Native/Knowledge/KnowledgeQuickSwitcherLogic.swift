import Foundation
import VesperClient

// MARK: - Knowledge Quick Switcher Models

public typealias KnowledgeQuickSwitcherScope = KlQuickSwitcherScope

extension KlQuickSwitcherScope: Identifiable {
    public var id: Self { self }
}

public enum KnowledgeQuickSwitcherTarget: Sendable, Equatable, Hashable {
    case page(KnowledgePageRow)
    case currentHeading(pageId: String, pageTitle: String, heading: KnowledgeOutlineHeading)
    case vaultHeading(KnowledgeHeadingRow)
    case attachment(KnowledgeAttachment)
}

public struct KnowledgeQuickSwitcherItem: Sendable, Equatable, Hashable, Identifiable {
    public let id: String
    public let scope: KnowledgeQuickSwitcherScope
    public let title: String
    public let subtitle: String
    public let badge: String?
    public let target: KnowledgeQuickSwitcherTarget

    public init(
        id: String,
        scope: KnowledgeQuickSwitcherScope,
        title: String,
        subtitle: String,
        badge: String? = nil,
        target: KnowledgeQuickSwitcherTarget
    ) {
        self.id = id
        self.scope = scope
        self.title = title
        self.subtitle = subtitle
        self.badge = badge
        self.target = target
    }
}

// MARK: - Fuzzy Ranking Logic

/// Fuzzy search & ranking engine for Knowledge Quick Switcher (`⌘O`), backed by Rust
/// (`domains::knowledge::panels::quick_switcher`).
public enum KnowledgeQuickSwitcherLogic: Sendable {
    /// Parses optional scope prefix shortcuts (`#query` -> headings, `!query` -> attachments).
    public static func parseQuery(
        _ raw: String,
        selectedScope: KnowledgeQuickSwitcherScope
    ) -> (scope: KnowledgeQuickSwitcherScope, text: String) {
        let res = klQuickSwitcherParseQuery(raw: raw, selectedScope: selectedScope)
        return (res.scope, res.text)
    }

    public static func search(
        query rawQuery: String,
        scope selectedScope: KnowledgeQuickSwitcherScope = .all,
        pages: [KnowledgePageRow],
        attachments: [KnowledgeAttachment],
        vaultHeadings: [KnowledgeHeadingRow] = [],
        currentPageId: String? = nil,
        currentPageTitle: String? = nil,
        currentHeadings: [KnowledgeOutlineHeading] = [],
        limit: Int = 40
    ) -> [KnowledgeQuickSwitcherItem] {
        let input = KlQsSearchInput(
            query: rawQuery,
            scope: selectedScope,
            pages: pages.map { p in
                KlQsPageInput(
                    id: p.id,
                    displayTitle: KnowledgeShellLogic.displayTitle(for: p),
                    path: p.path,
                    folderDisplay: knShellFolderDisplay(path: p.path),
                    tags: KnowledgeShellLogic.tags(of: p.properties),
                    summary: p.summary,
                    kind: p.kind
                )
            },
            attachments: attachments,
            vaultHeadings: vaultHeadings,
            currentPageId: currentPageId,
            currentPageTitle: currentPageTitle,
            currentHeadings: currentHeadings,
            limit: UInt32(max(0, limit))
        )
        let results = klQuickSwitcherSearch(input: input)
        return results.compactMap { r in
            let idx = Int(r.targetIndex)
            let target: KnowledgeQuickSwitcherTarget
            switch r.targetKind {
            case .page:
                guard idx < pages.count else { return nil }
                target = .page(pages[idx])
            case .currentHeading:
                guard let currentPageId, idx < currentHeadings.count else { return nil }
                target = .currentHeading(
                    pageId: currentPageId,
                    pageTitle: r.pageLabel ?? "Current doc",
                    heading: currentHeadings[idx]
                )
            case .vaultHeading:
                guard idx < vaultHeadings.count else { return nil }
                target = .vaultHeading(vaultHeadings[idx])
            case .attachment:
                guard idx < attachments.count else { return nil }
                target = .attachment(attachments[idx])
            }
            return KnowledgeQuickSwitcherItem(
                id: r.id,
                scope: r.scope,
                title: r.title,
                subtitle: r.subtitle,
                badge: r.badge,
                target: target
            )
        }
    }
}
