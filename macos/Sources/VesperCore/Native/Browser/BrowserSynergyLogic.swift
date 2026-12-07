import Foundation
import VesperClient

// MARK: - Persistent Web Highlights & Knowledge Backlinks

public enum BrowserHighlightColor: String, Codable, Sendable, CaseIterable, Hashable, Identifiable {
    case yellow
    case green
    case blue
    case pink
    case purple

    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .yellow: "Yellow"
        case .green: "Green"
        case .blue: "Blue"
        case .pink: "Pink"
        case .purple: "Purple"
        }
    }

    public var webBackgroundRGBA: String {
        switch self {
        case .yellow: "rgba(255, 224, 102, 0.45)"
        case .green: "rgba(116, 224, 152, 0.40)"
        case .blue: "rgba(116, 185, 255, 0.40)"
        case .pink: "rgba(255, 148, 194, 0.42)"
        case .purple: "rgba(186, 148, 255, 0.40)"
        }
    }

    public var webBorderRGBA: String {
        switch self {
        case .yellow: "rgba(217, 163, 0, 0.72)"
        case .green: "rgba(38, 166, 91, 0.68)"
        case .blue: "rgba(41, 128, 230, 0.68)"
        case .pink: "rgba(219, 68, 136, 0.68)"
        case .purple: "rgba(138, 86, 232, 0.68)"
        }
    }
}

public struct BrowserWebHighlight: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: UUID
    /// Canonical normalized URL key (no fragment, no tracking params, no leading www.).
    public var url: String
    /// Original URL when the highlight was captured.
    public var originalURL: String
    public var quote: String
    public var prefix: String
    public var suffix: String
    public var note: String?
    public var color: BrowserHighlightColor
    public var knowledgePageId: String?
    public var createdAt: Date

    public init(
        id: UUID = UUID(),
        url: String,
        originalURL: String? = nil,
        quote: String,
        prefix: String = "",
        suffix: String = "",
        note: String? = nil,
        color: BrowserHighlightColor = .yellow,
        knowledgePageId: String? = nil,
        createdAt: Date = Date()
    ) {
        self.id = id
        self.url = url
        self.originalURL = originalURL ?? url
        self.quote = quote
        self.prefix = prefix
        self.suffix = suffix
        self.note = note
        self.color = color
        self.knowledgePageId = knowledgePageId
        self.createdAt = createdAt
    }

    enum CodingKeys: String, CodingKey {
        case id
        case url
        case originalURL = "original_url"
        case quote
        case prefix
        case suffix
        case note
        case color
        case knowledgePageId = "knowledge_page_id"
        case createdAt = "created_at"
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(UUID.self, forKey: .id) ?? UUID()
        url = try c.decodeIfPresent(String.self, forKey: .url) ?? ""
        originalURL = try c.decodeIfPresent(String.self, forKey: .originalURL) ?? url
        quote = try c.decodeIfPresent(String.self, forKey: .quote) ?? ""
        prefix = try c.decodeIfPresent(String.self, forKey: .prefix) ?? ""
        suffix = try c.decodeIfPresent(String.self, forKey: .suffix) ?? ""
        note = try c.decodeIfPresent(String.self, forKey: .note)
        color = try c.decodeIfPresent(BrowserHighlightColor.self, forKey: .color) ?? .yellow
        knowledgePageId = try c.decodeIfPresent(String.self, forKey: .knowledgePageId)
        createdAt = try c.decodeIfPresent(Date.self, forKey: .createdAt) ?? Date()
    }
}

public enum BrowserURLNormalizer {
    /// Produces a stable canonical key for http(s) URLs so fragments, `www.`, trailing slashes,
    /// and tracking query params don't split Knowledge backlinks or web highlights.
    public static func canonicalPageKey(for rawURL: String) -> String? {
        struct Req: Encodable { let value: String }
        struct Resp: Decodable { let value: String? }
        let json = brCoreCall(op: "synergy.canonical_page_key", inputJson: RustBridge.encode(Req(value: rawURL)))
        return RustBridge.decode(Resp.self, from: json)?.value
    }

    public static func hostKey(for rawURL: String) -> String? {
        struct Req: Encodable { let value: String }
        struct Resp: Decodable { let value: String? }
        let json = brCoreCall(op: "synergy.host_key", inputJson: RustBridge.encode(Req(value: rawURL)))
        return RustBridge.decode(Resp.self, from: json)?.value
    }
}

public struct BrowserKnowledgeBacklink: Sendable, Equatable, Hashable, Identifiable {
    public enum MatchKind: Int, Sendable, Equatable, Hashable, Comparable {
        case exactURL = 0
        case sameDomain = 1

        public static func < (lhs: MatchKind, rhs: MatchKind) -> Bool {
            lhs.rawValue < rhs.rawValue
        }

        public var badgeLabel: String {
            switch self {
            case .exactURL: "This page"
            case .sameDomain: "Same site"
            }
        }
    }

    public var id: String
    public var title: String
    public var path: String
    public var matchKind: MatchKind
    public var sourceURL: String?
    public var updatedAt: String

    public init(
        id: String,
        title: String,
        path: String,
        matchKind: MatchKind,
        sourceURL: String? = nil,
        updatedAt: String = ""
    ) {
        self.id = id
        self.title = title
        self.path = path
        self.matchKind = matchKind
        self.sourceURL = sourceURL
        self.updatedAt = updatedAt
    }
}

public enum BrowserKnowledgeMatcher {
    /// Finds Knowledge pages linked to the current web page via `source` / `url` / `source_site`
    /// properties, prioritizing exact page matches ahead of same-domain notes.
    public static func matchingPages(
        for urlString: String,
        in pages: [KnowledgePageRow]
    ) -> [BrowserKnowledgeBacklink] {
        struct PageWire: Encodable {
            let id: String
            let title: String
            let path: String
            let source: String?
            let url: String?
            let sourceSite: String?
            let updatedAt: String
        }
        struct Req: Encodable {
            let urlString: String
            let pages: [PageWire]
        }
        struct BacklinkWire: Decodable {
            let id: String
            let title: String
            let path: String
            let matchKind: Int
            let sourceUrl: String?
            let updatedAt: String
        }

        let wirePages = pages.map { page in
            PageWire(
                id: page.id,
                title: page.title,
                path: page.path,
                source: stringProperty("source", in: page.properties),
                url: stringProperty("url", in: page.properties),
                sourceSite: stringProperty("source_site", in: page.properties),
                updatedAt: page.updatedAt
            )
        }
        let json = brCoreCall(
            op: "synergy.matching_pages",
            inputJson: RustBridge.encode(Req(urlString: urlString, pages: wirePages))
        )
        guard let decoded = RustBridge.decode([BacklinkWire].self, from: json) else { return [] }
        return decoded.compactMap { row in
            guard let kind = BrowserKnowledgeBacklink.MatchKind(rawValue: row.matchKind) else { return nil }
            return BrowserKnowledgeBacklink(
                id: row.id,
                title: row.title,
                path: row.path,
                matchKind: kind,
                sourceURL: row.sourceUrl,
                updatedAt: row.updatedAt
            )
        }
    }

    private static func stringProperty(_ key: String, in props: [String: JSONValue]) -> String? {
        guard case .string(let raw)? = props[key] else { return nil }
        return raw
    }
}

public enum BrowserHighlightFormatter {
    private static func isoTimestamp(for date: Date) -> String {
        date.formatted(.iso8601.year().month().day().time(includingFractionalSeconds: false).timeZone(separator: .colon))
    }

    public static func highlightBlock(for highlight: BrowserWebHighlight) -> String {
        struct Req: Encodable {
            let id: String
            let quote: String
            let note: String?
            let color: String
            let timestampIso8601: String
        }
        struct Resp: Decodable { let value: String }
        let json = brCoreCall(
            op: "synergy.highlight_block",
            inputJson: RustBridge.encode(Req(
                id: highlight.id.uuidString.lowercased(),
                quote: highlight.quote,
                note: highlight.note,
                color: highlight.color.rawValue,
                timestampIso8601: isoTimestamp(for: highlight.createdAt)
            ))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? ""
    }

    /// Creates or appends a highlight blockquote under `## Highlights` in a Knowledge literature note.
    public static func appendHighlightMarkdown(
        existingBody: String?,
        pageTitle: String,
        pageURL: String,
        highlight: BrowserWebHighlight
    ) -> String {
        struct Req: Encodable {
            let existingBody: String?
            let pageTitle: String
            let pageUrl: String
            let id: String
            let quote: String
            let note: String?
            let color: String
            let timestampIso8601: String
        }
        struct Resp: Decodable { let value: String }
        let json = brCoreCall(
            op: "synergy.append_highlight_markdown",
            inputJson: RustBridge.encode(Req(
                existingBody: existingBody,
                pageTitle: pageTitle,
                pageUrl: pageURL,
                id: highlight.id.uuidString.lowercased(),
                quote: highlight.quote,
                note: highlight.note,
                color: highlight.color.rawValue,
                timestampIso8601: isoTimestamp(for: highlight.createdAt)
            ))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? ""
    }

    public static func noteBodyForClip(
        title: String,
        url: String,
        selection: String
    ) -> String {
        struct Req: Encodable { let title: String; let url: String; let selection: String }
        struct Resp: Decodable { let value: String }
        let json = brCoreCall(
            op: "synergy.note_body_for_clip",
            inputJson: RustBridge.encode(Req(title: title, url: url, selection: selection))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? ""
    }
}

public enum BrowserHighlightScripts {
    private struct StringResp: Decodable { let value: String }

    /// Captures the current page text selection plus surrounding prefix/suffix context for
    /// reliable re-highlighting when the user revisits the page.
    public static var extractSelectionContextJS: String {
        let json = brCoreCall(op: "synergy.extract_selection_context_js", inputJson: "{}")
        return RustBridge.decode(StringResp.self, from: json)?.value ?? ""
    }

    /// Generates an idempotent JS snippet that wraps matching text passages in `<mark data-vesper-highlight="...">`.
    public static func applyHighlightsJS(highlights: [BrowserWebHighlight]) -> String {
        struct ItemWire: Encodable {
            let id: String
            let quote: String
            let prefix: String
            let suffix: String
            let color: String
        }
        struct Req: Encodable { let highlights: [ItemWire] }
        let items = highlights.map {
            ItemWire(
                id: $0.id.uuidString.lowercased(),
                quote: $0.quote,
                prefix: $0.prefix,
                suffix: $0.suffix,
                color: $0.color.rawValue
            )
        }
        let json = brCoreCall(
            op: "synergy.apply_highlights_js",
            inputJson: RustBridge.encode(Req(highlights: items))
        )
        return RustBridge.decode(StringResp.self, from: json)?.value ?? "0;"
    }

    public static func scrollToHighlightJS(id: UUID) -> String {
        struct Req: Encodable { let value: String }
        let json = brCoreCall(
            op: "synergy.scroll_to_highlight_js",
            inputJson: RustBridge.encode(Req(value: id.uuidString.lowercased()))
        )
        return RustBridge.decode(StringResp.self, from: json)?.value ?? "false;"
    }

    public static func removeHighlightJS(id: UUID) -> String {
        struct Req: Encodable { let value: String }
        let json = brCoreCall(
            op: "synergy.remove_highlight_js",
            inputJson: RustBridge.encode(Req(value: id.uuidString.lowercased()))
        )
        return RustBridge.decode(StringResp.self, from: json)?.value ?? "0;"
    }
}

// MARK: - Space-Bound Tab Groups & Smart Clip Routing

public struct BrowserSpaceSummary: Sendable, Equatable, Hashable {
    public var id: String
    public var name: String
    public var personaId: String?
    public var defaultKnowledgeFolder: String?
    public var firstKnowledgeFolder: String?

    public init(
        id: String,
        name: String,
        personaId: String? = nil,
        defaultKnowledgeFolder: String? = nil,
        firstKnowledgeFolder: String? = nil
    ) {
        self.id = id
        self.name = name
        self.personaId = personaId
        self.defaultKnowledgeFolder = defaultKnowledgeFolder
        self.firstKnowledgeFolder = firstKnowledgeFolder
    }

    public init(space: API.ChatSpace) {
        let folderLinks = (space.knowledgeLinks ?? []).filter { $0.kind == .folder && !$0.path.isEmpty }
        let defaultFolder = folderLinks.first(where: \.isDefaultTarget)?.path
        let firstFolder = folderLinks.first?.path
        self.init(
            id: space.id,
            name: space.name,
            personaId: space.personaId,
            defaultKnowledgeFolder: defaultFolder,
            firstKnowledgeFolder: firstFolder
        )
    }
}

public enum BrowserSpaceRoutingLogic {
    private struct SpaceWire: Encodable {
        let id: String
        let name: String
        let personaId: String?
        let defaultKnowledgeFolder: String?
        let firstKnowledgeFolder: String?

        init(_ s: BrowserSpaceSummary) {
            self.id = s.id
            self.name = s.name
            self.personaId = s.personaId
            self.defaultKnowledgeFolder = s.defaultKnowledgeFolder
            self.firstKnowledgeFolder = s.firstKnowledgeFolder
        }
    }

    /// Resolves the bound Vesper Space for a tab: Tab Group binding takes precedence over Profile binding.
    public static func resolvedSpaceId(
        for tab: BrowserTabRecord,
        tabGroups: [BrowserTabGroup],
        profileSpaceId: String?
    ) -> String? {
        struct GroupWire: Encodable { let id: String; let spaceId: String? }
        struct Req: Encodable {
            let tabGroupId: String?
            let tabGroups: [GroupWire]
            let profileSpaceId: String?
        }
        struct Resp: Decodable { let value: String? }
        let json = brCoreCall(
            op: "synergy.resolved_space_id",
            inputJson: RustBridge.encode(Req(
                tabGroupId: tab.groupId?.uuidString,
                tabGroups: tabGroups.map { GroupWire(id: $0.id.uuidString, spaceId: $0.spaceId) },
                profileSpaceId: profileSpaceId
            ))
        )
        return RustBridge.decode(Resp.self, from: json)?.value
    }

    /// Determines the destination Knowledge folder for clippings and screenshots:
    /// 1. Bound Space's default linked Knowledge folder (`isDefaultTarget`)
    /// 2. Bound Space's first linked Knowledge folder
    /// 3. `Spaces/<SpaceName>/Clippings`
    /// 4. `Clippings` when no Space is bound.
    public static func clipFolder(for space: BrowserSpaceSummary?) -> String {
        struct Req: Encodable { let space: SpaceWire? }
        struct Resp: Decodable { let value: String }
        let json = brCoreCall(
            op: "synergy.clip_folder",
            inputJson: RustBridge.encode(Req(space: space.map(SpaceWire.init)))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? "Clippings"
    }

    public static func clipProperties(
        url: String,
        title: String,
        host: String,
        space: BrowserSpaceSummary?,
        clippedFrom: String = "browser"
    ) -> [String: JSONValue] {
        struct Req: Encodable {
            let url: String
            let title: String
            let host: String
            let space: SpaceWire?
            let clippedFrom: String
        }
        let json = brCoreCall(
            op: "synergy.clip_properties",
            inputJson: RustBridge.encode(Req(
                url: url,
                title: title,
                host: host,
                space: space.map(SpaceWire.init),
                clippedFrom: clippedFrom
            ))
        )
        return RustBridge.decode([String: JSONValue].self, from: json) ?? [:]
    }

    /// Picks the best default share target in the Share popover for a tab.
    public static func defaultShareTarget(
        space: BrowserSpaceSummary?,
        companionChatId: String?,
        personas: [BrowserExtensionPersona]
    ) -> String {
        struct Req: Encodable {
            let space: SpaceWire?
            let companionChatId: String?
            let personas: [BrowserExtensionPersona]
        }
        struct Resp: Decodable { let value: String }
        let json = brCoreCall(
            op: "synergy.default_share_target",
            inputJson: RustBridge.encode(Req(
                space: space.map(SpaceWire.init),
                companionChatId: companionChatId,
                personas: personas
            ))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? "companion"
    }

    public static func safeFolderSegment(_ raw: String) -> String {
        struct Req: Encodable { let value: String }
        struct Resp: Decodable { let value: String }
        let json = brCoreCall(op: "synergy.safe_folder_segment", inputJson: RustBridge.encode(Req(value: raw)))
        return RustBridge.decode(Resp.self, from: json)?.value ?? "Space"
    }
}

// MARK: - Companion Auto-Follow & Multi-Tab Sharing

public struct BrowserMultiTabInput: Sendable, Equatable {
    public var tabId: UUID
    public var url: String
    public var title: String
    public var text: String
    public var isPrivate: Bool

    public init(tabId: UUID, url: String, title: String, text: String, isPrivate: Bool = false) {
        self.tabId = tabId
        self.url = url
        self.title = title
        self.text = text
        self.isPrivate = isPrivate
    }
}

public struct BrowserMultiTabBundle: Sendable, Equatable {
    public var primaryURL: String
    public var title: String
    public var combinedText: String
    public var includedCount: Int
    public var skippedCount: Int
    public var includedTabIDs: [UUID]

    public init(
        primaryURL: String,
        title: String,
        combinedText: String,
        includedCount: Int,
        skippedCount: Int,
        includedTabIDs: [UUID]
    ) {
        self.primaryURL = primaryURL
        self.title = title
        self.combinedText = combinedText
        self.includedCount = includedCount
        self.skippedCount = skippedCount
        self.includedTabIDs = includedTabIDs
    }
}

public enum BrowserMultiTabShareLogic {
    /// Leaves comfortable headroom below the server's 200,000-rune snapshot cap.
    public static let maxCombinedRunes = 185_000
    public static let maxPerTabRunes = 45_000

    /// Returns whether a tab may be automatically pushed to Companion Chat under Follow Active Tab.
    /// Private tabs, empty tabs, non-http(s) URLs, and never-share hosts are always excluded.
    public static func isAutoFollowEligible(
        urlString: String,
        isPrivate: Bool,
        isCompanionOpen: Bool,
        neverShare: BrowserNeverShareLists
    ) -> Bool {
        struct Req: Encodable {
            let urlString: String
            let isPrivate: Bool
            let isCompanionOpen: Bool
            let neverShare: BrowserNeverShareLists
        }
        struct Resp: Decodable { let value: Bool }
        let json = brCoreCall(
            op: "synergy.is_auto_follow_eligible",
            inputJson: RustBridge.encode(Req(
                urlString: urlString,
                isPrivate: isPrivate,
                isCompanionOpen: isCompanionOpen,
                neverShare: neverShare
            ))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? false
    }

    /// Combines multiple open browser tabs into one cleanly structured, redacted snapshot payload
    /// compatible with Vesper's `browser_snapshot` tool, skipping private & never-share tabs.
    public static func buildBundle(
        tabs: [BrowserMultiTabInput],
        groupName: String? = nil,
        neverShare: BrowserNeverShareLists = BrowserNeverShareLists()
    ) -> BrowserMultiTabBundle? {
        struct TabWire: Encodable {
            let tabId: String
            let url: String
            let title: String
            let text: String
            let isPrivate: Bool
        }
        struct Req: Encodable {
            let tabs: [TabWire]
            let groupName: String?
            let neverShare: BrowserNeverShareLists
        }
        struct BundleWire: Decodable {
            let primaryUrl: String
            let title: String
            let combinedText: String
            let includedCount: Int
            let skippedCount: Int
            let includedTabIds: [String]
        }
        struct Resp: Decodable { let bundle: BundleWire? }

        let wireTabs = tabs.map {
            TabWire(tabId: $0.tabId.uuidString, url: $0.url, title: $0.title, text: $0.text, isPrivate: $0.isPrivate)
        }
        let json = brCoreCall(
            op: "synergy.build_multi_tab_bundle",
            inputJson: RustBridge.encode(Req(tabs: wireTabs, groupName: groupName, neverShare: neverShare))
        )
        guard let b = RustBridge.decode(Resp.self, from: json)?.bundle else { return nil }
        return BrowserMultiTabBundle(
            primaryURL: b.primaryUrl,
            title: b.title,
            combinedText: b.combinedText,
            includedCount: b.includedCount,
            skippedCount: b.skippedCount,
            includedTabIDs: b.includedTabIds.compactMap(UUID.init(uuidString:))
        )
    }
}
