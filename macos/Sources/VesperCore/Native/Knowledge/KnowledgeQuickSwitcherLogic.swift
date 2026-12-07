import Foundation
import VesperClient

// MARK: - Knowledge Quick Switcher Models

public enum KnowledgeQuickSwitcherScope: String, Sendable, CaseIterable, Hashable, Identifiable {
    case all = "All"
    case pages = "Docs"
    case headings = "Headings"
    case attachments = "Attachments"

    public var id: String { rawValue }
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
    private struct ParseReq: Encodable { let raw: String; let selectedScope: String }
    private struct ParseRes: Decodable { let scope: String; let text: String }
    private struct PageDTO: Encodable {
        let id: String; let displayTitle: String; let path: String; let folderDisplay: String
        let tags: [String]; let summary: String; let kind: String
    }
    private struct CurHeadingDTO: Encodable { let index: Int; let level: Int; let text: String }
    private struct VaultHeadingDTO: Encodable {
        let id: String; let pageId: String; let pageTitle: String; let pagePath: String
        let pageNameFallback: String; let level: Int; let heading: String
    }
    private struct AttDTO: Encodable {
        let id: String; let filename: String; let path: String; let contentType: String
        let usageSummary: String; let isOrphaned: Bool
    }
    private struct SearchReq: Encodable {
        let query: String; let scope: String; let pages: [PageDTO]; let attachments: [AttDTO]
        let vaultHeadings: [VaultHeadingDTO]; let currentPageId: String?; let currentPageTitle: String?
        let currentHeadings: [CurHeadingDTO]; let limit: Int
    }
    private struct ResultDTO: Decodable {
        let id: String; let scope: String; let title: String; let subtitle: String
        let badge: String?; let targetKind: String; let targetIndex: Int; let pageLabel: String?
    }

    /// Parses optional scope prefix shortcuts (`#query` -> headings, `!query` -> attachments).
    public static func parseQuery(
        _ raw: String,
        selectedScope: KnowledgeQuickSwitcherScope
    ) -> (scope: KnowledgeQuickSwitcherScope, text: String) {
        let json = knPanelsCall(
            op: "quick_switcher.parse_query",
            inputJson: RustBridge.encode(ParseReq(raw: raw, selectedScope: selectedScope.rawValue))
        )
        guard let res = RustBridge.decode(ParseRes.self, from: json) else {
            return (selectedScope, raw.trimmingCharacters(in: .whitespacesAndNewlines))
        }
        return (KnowledgeQuickSwitcherScope(rawValue: res.scope) ?? selectedScope, res.text)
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
        let req = SearchReq(
            query: rawQuery,
            scope: selectedScope.rawValue,
            pages: pages.map { p in
                let kindStr: String = switch p.kind {
                case .sheet: "sheet"
                case .deck: "deck"
                case .design: "design"
                case .document: "document"
                }
                return PageDTO(
                    id: p.id,
                    displayTitle: KnowledgeShellLogic.displayTitle(for: p),
                    path: p.path,
                    folderDisplay: KnowledgeShellLogic.folderDisplay(of: p.path),
                    tags: KnowledgeShellLogic.tags(of: p.properties),
                    summary: p.summary,
                    kind: kindStr
                )
            },
            attachments: attachments.map {
                AttDTO(
                    id: $0.id,
                    filename: $0.filename,
                    path: $0.path,
                    contentType: $0.contentType,
                    usageSummary: $0.usageSummary,
                    isOrphaned: $0.isOrphaned
                )
            },
            vaultHeadings: vaultHeadings.map {
                VaultHeadingDTO(
                    id: $0.id,
                    pageId: $0.pageId,
                    pageTitle: $0.pageTitle,
                    pagePath: $0.pagePath,
                    pageNameFallback: KnowledgeShellLogic.nameOf($0.pagePath),
                    level: $0.level,
                    heading: $0.heading
                )
            },
            currentPageId: currentPageId,
            currentPageTitle: currentPageTitle,
            currentHeadings: currentHeadings.map { CurHeadingDTO(index: $0.index, level: $0.level, text: $0.text) },
            limit: max(0, limit)
        )
        let json = knPanelsCall(op: "quick_switcher.search", inputJson: RustBridge.encode(req))
        let results = RustBridge.decode([ResultDTO].self, from: json, fallback: [])
        return results.compactMap { r in
            let scope = KnowledgeQuickSwitcherScope(rawValue: r.scope) ?? .pages
            let target: KnowledgeQuickSwitcherTarget
            switch r.targetKind {
            case "page":
                guard r.targetIndex < pages.count else { return nil }
                target = .page(pages[r.targetIndex])
            case "currentHeading":
                guard let currentPageId, r.targetIndex < currentHeadings.count else { return nil }
                target = .currentHeading(
                    pageId: currentPageId,
                    pageTitle: r.pageLabel ?? "Current doc",
                    heading: currentHeadings[r.targetIndex]
                )
            case "vaultHeading":
                guard r.targetIndex < vaultHeadings.count else { return nil }
                target = .vaultHeading(vaultHeadings[r.targetIndex])
            case "attachment":
                guard r.targetIndex < attachments.count else { return nil }
                target = .attachment(attachments[r.targetIndex])
            default:
                return nil
            }
            return KnowledgeQuickSwitcherItem(
                id: r.id,
                scope: scope,
                title: r.title,
                subtitle: r.subtitle,
                badge: r.badge,
                target: target
            )
        }
    }
}
