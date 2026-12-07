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
    public var url: String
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
        case id, url, quote, prefix, suffix, note, color
        case originalURL = "original_url"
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
    public static func canonicalPageKey(for rawURL: String) -> String? {
        brSynergyCanonicalPageKey(rawUrl: rawURL)
    }

    public static func hostKey(for rawURL: String) -> String? {
        brSynergyHostKey(rawUrl: rawURL)
    }
}

public typealias BrowserKnowledgeBacklink = BrKnowledgeBacklink

extension BrKnowledgeBacklink: Identifiable {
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

    public var matchKind: MatchKind {
        MatchKind(rawValue: Int(rawMatchKind)) ?? .sameDomain
    }

    public var sourceURL: String? { sourceUrl }

    public init(
        id: String,
        title: String,
        path: String,
        matchKind: MatchKind,
        sourceURL: String? = nil,
        updatedAt: String = ""
    ) {
        self.init(
            id: id,
            title: title,
            path: path,
            rawMatchKind: Int64(matchKind.rawValue),
            sourceUrl: sourceURL,
            updatedAt: updatedAt
        )
    }
}

public enum BrowserKnowledgeMatcher {
    public static func matchingPages(
        for urlString: String,
        in pages: [KnowledgePageRow]
    ) -> [BrowserKnowledgeBacklink] {
        let inputs = pages.map { page in
            BrKnowledgePageInput(
                id: page.id,
                title: page.title,
                path: page.path,
                source: stringProperty("source", in: page.properties),
                url: stringProperty("url", in: page.properties),
                sourceSite: stringProperty("source_site", in: page.properties),
                updatedAt: page.updatedAt
            )
        }
        return brSynergyMatchingPages(urlString: urlString, pages: inputs)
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
        brSynergyHighlightBlock(
            id: highlight.id.uuidString.lowercased(),
            quote: highlight.quote,
            note: highlight.note,
            color: highlight.color.rawValue,
            timestampIso8601: isoTimestamp(for: highlight.createdAt)
        )
    }

    public static func appendHighlightMarkdown(
        existingBody: String?,
        pageTitle: String,
        pageURL: String,
        highlight: BrowserWebHighlight
    ) -> String {
        brSynergyAppendHighlightMarkdown(
            existingBody: existingBody,
            pageTitle: pageTitle,
            pageUrl: pageURL,
            id: highlight.id.uuidString.lowercased(),
            quote: highlight.quote,
            note: highlight.note,
            color: highlight.color.rawValue,
            timestampIso8601: isoTimestamp(for: highlight.createdAt)
        )
    }

    public static func noteBodyForClip(
        title: String,
        url: String,
        selection: String
    ) -> String {
        brSynergyNoteBodyForClip(title: title, url: url, selection: selection)
    }
}

public enum BrowserHighlightScripts {
    public static var extractSelectionContextJS: String {
        brSynergyExtractSelectionContextJs()
    }

    public static func applyHighlightsJS(highlights: [BrowserWebHighlight]) -> String {
        let items = highlights.map {
            BrHighlightScriptItem(
                id: $0.id.uuidString.lowercased(),
                quote: $0.quote,
                prefix: $0.prefix,
                suffix: $0.suffix,
                color: $0.color.rawValue
            )
        }
        return brSynergyApplyHighlightsJs(highlights: items)
    }

    public static func scrollToHighlightJS(id: UUID) -> String {
        brSynergyScrollToHighlightJs(id: id.uuidString.lowercased())
    }

    public static func removeHighlightJS(id: UUID) -> String {
        brSynergyRemoveHighlightJs(id: id.uuidString.lowercased())
    }
}

// MARK: - Space-Bound Tab Groups & Smart Clip Routing

public typealias BrowserSpaceSummary = BrSpaceSummary

extension BrSpaceSummary {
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
    public static func resolvedSpaceId(
        for tab: BrowserTabRecord,
        tabGroups: [BrowserTabGroup],
        profileSpaceId: String?
    ) -> String? {
        brSynergyResolvedSpaceId(
            tabGroupId: tab.groupId?.uuidString,
            tabGroups: tabGroups.map { BrTabGroupSpaceInput(id: $0.id.uuidString, spaceId: $0.spaceId) },
            profileSpaceId: profileSpaceId
        )
    }

    public static func clipFolder(for space: BrowserSpaceSummary?) -> String {
        brSynergyClipFolder(space: space)
    }

    public static func clipProperties(
        url: String,
        title: String,
        host: String,
        space: BrowserSpaceSummary?,
        clippedFrom: String = "browser"
    ) -> [String: JSONValue] {
        brSynergyClipProperties(
            url: url,
            title: title,
            host: host,
            space: space,
            clippedFrom: clippedFrom
        ).mapValues(JSONValue.string)
    }

    public static func defaultShareTarget(
        space: BrowserSpaceSummary?,
        companionChatId: String?,
        personas: [BrowserExtensionPersona]
    ) -> String {
        brSynergyDefaultShareTarget(
            space: space,
            companionChatId: companionChatId,
            personas: personas.map { BrExtensionPersonaInput(id: $0.id, name: $0.name, isDefault: $0.isDefault) }
        )
    }

    public static func safeFolderSegment(_ raw: String) -> String {
        brSynergySafeFolderSegment(raw: raw)
    }
}

// MARK: - Companion Auto-Follow & Multi-Tab Sharing

public typealias BrowserMultiTabInput = BrMultiTabInput
public typealias BrowserMultiTabBundle = BrMultiTabBundle

extension BrMultiTabInput {
    public var tabId: UUID { UUID(uuidString: rawTabId) ?? UUID() }

    public init(tabId: UUID, url: String, title: String, text: String, isPrivate: Bool = false) {
        self.init(rawTabId: tabId.uuidString, url: url, title: title, text: text, isPrivate: isPrivate)
    }
}

extension BrMultiTabBundle {
    public var primaryURL: String { primaryUrl }
    public var includedCount: Int { Int(rawIncludedCount) }
    public var skippedCount: Int { Int(rawSkippedCount) }
    public var includedTabIDs: [UUID] { rawIncludedTabIds.compactMap(UUID.init(uuidString:)) }

    public init(
        primaryURL: String,
        title: String,
        combinedText: String,
        includedCount: Int,
        skippedCount: Int,
        includedTabIDs: [UUID]
    ) {
        self.init(
            primaryUrl: primaryURL,
            title: title,
            combinedText: combinedText,
            rawIncludedCount: Int64(includedCount),
            rawSkippedCount: Int64(skippedCount),
            rawIncludedTabIds: includedTabIDs.map(\.uuidString)
        )
    }
}

public enum BrowserMultiTabShareLogic {
    public static let maxCombinedRunes = 185_000
    public static let maxPerTabRunes = 45_000

    public static func isAutoFollowEligible(
        urlString: String,
        isPrivate: Bool,
        isCompanionOpen: Bool,
        neverShare: BrowserNeverShareLists
    ) -> Bool {
        brSynergyIsAutoFollowEligible(
            urlString: urlString,
            isPrivate: isPrivate,
            isCompanionOpen: isCompanionOpen,
            neverShare: neverShare
        )
    }

    public static func buildBundle(
        tabs: [BrowserMultiTabInput],
        groupName: String? = nil,
        neverShare: BrowserNeverShareLists = BrowserNeverShareLists()
    ) -> BrowserMultiTabBundle? {
        brSynergyBuildMultiTabBundle(tabs: tabs, groupName: groupName, neverShare: neverShare)
    }
}
