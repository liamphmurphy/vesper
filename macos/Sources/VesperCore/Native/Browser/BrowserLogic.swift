import Foundation
import VesperClient

// MARK: - Omnibox & URL Resolution

public enum BrowserURLResolver {
    public static func resolve(_ raw: String, searchEngine: BrowserSearchEngine = .duckDuckGo) -> URL? {
        guard let str = brLogicResolveUrl(raw: raw, searchEngine: searchEngine.rawValue) else { return nil }
        return URL(string: str)
    }

    public static func isWebURL(_ url: URL) -> Bool {
        brLogicIsWebUrl(url: url.absoluteString)
    }

    public static func displayHost(for urlString: String) -> String {
        brLogicDisplayHost(urlString: urlString)
    }

    public static func displayAddress(for urlString: String) -> String {
        brLogicDisplayAddress(urlString: urlString)
    }
}

// MARK: - Page Privacy, Redaction & Site Actions

public typealias BrowserNeverShareLists = BrNeverShareLists
public typealias BrowserPageShareCheck = BrPageShareCheck
public typealias BrowserSiteAction = BrSiteAction

extension BrNeverShareLists: Codable {
    public init() {
        self.init(builtin: [], mine: [])
    }

    enum CodingKeys: String, CodingKey {
        case builtin, mine
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            builtin: try c.decodeIfPresent([String].self, forKey: .builtin) ?? [],
            mine: try c.decodeIfPresent([String].self, forKey: .mine) ?? []
        )
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(builtin, forKey: .builtin)
        try c.encode(mine, forKey: .mine)
    }
}

extension BrPageShareCheck {
    public init(ok: Bool, host: String? = nil, reason: String? = nil) {
        self.init(ok: ok, host: host, isUserBlocked: false, reason: reason)
    }
}

extension BrSiteAction: Identifiable {}

public enum BrowserPageGuard {
    public static func normalizeHost(_ raw: String) -> String? {
        brLogicNormalizeHost(raw: raw)
    }

    public static func isCovered(_ host: String, by entry: String) -> Bool {
        brLogicIsCovered(host: host, entry: entry)
    }

    public static func shareablePage(
        url urlString: String,
        isPrivate: Bool,
        neverShare: BrowserNeverShareLists
    ) -> BrowserPageShareCheck {
        brLogicShareablePage(url: urlString, isPrivate: isPrivate, neverShare: neverShare)
    }

    public static func samePage(_ a: String, _ b: String) -> Bool {
        brLogicSamePage(a: a, b: b)
    }

    public static func redactCardNumbers(_ text: String) -> String {
        brLogicRedactCardNumbers(text: text)
    }

    public static func passesLuhn(_ digits: String) -> Bool {
        brLogicPassesLuhn(digits: digits)
    }

    public static func siteActions(url urlString: String, personas: [BrowserExtensionPersona]) -> [BrowserSiteAction] {
        brLogicSiteActions(
            url: urlString,
            personas: personas.map { BrExtensionPersonaInput(id: $0.id, name: $0.name, isDefault: $0.isDefault) }
        )
    }
}

// MARK: - Tab Ordering, Shortcuts & Omnibox Suggestions

public typealias BrowserOmniboxSuggestion = BrOmniboxSuggestion

extension BrOmniboxSuggestion: Identifiable {
    public typealias Kind = BrOmniboxSuggestionKind

    public var tabId: UUID? {
        rawTabId.flatMap(UUID.init(uuidString:))
    }

    public init(id: String, kind: Kind, title: String, url: String, subtitle: String, tabId: UUID? = nil) {
        self.init(
            id: id,
            kind: kind,
            title: title,
            url: url,
            subtitle: subtitle,
            rawTabId: tabId?.uuidString
        )
    }
}

public enum BrowserTabListLogic {
    public static func displayOrder<T>(_ tabs: [T], isPinned: (T) -> Bool) -> [T] {
        let indices = brLogicTabDisplayOrder(pinnedFlags: tabs.map(isPinned))
        return indices.compactMap { idx in
            let i = Int(idx)
            return i >= 0 && i < tabs.count ? tabs[i] : nil
        }
    }

    public static func indexForNumberedShortcut(_ number: Int, count: Int) -> Int? {
        brLogicIndexForNumberedShortcut(number: Int64(number), count: Int64(count)).map(Int.init)
    }

    public static func nextIndex(after current: Int?, count: Int) -> Int? {
        brLogicNextIndex(current: current.map(Int64.init), count: Int64(count)).map(Int.init)
    }

    public static func previousIndex(before current: Int?, count: Int) -> Int? {
        brLogicPreviousIndex(current: current.map(Int64.init), count: Int64(count)).map(Int.init)
    }

    public static func recordVisit(
        url: String,
        title: String,
        at date: Date = Date(),
        in history: [BrowserHistoryEntry],
        limit: Int = BrowserStorage.maxHistoryEntries
    ) -> [BrowserHistoryEntry] {
        let wireHistory = history.map {
            BrHistoryEntryWire(
                id: $0.id,
                url: $0.url,
                title: $0.title,
                visitedAt: $0.visitedAt.timeIntervalSince1970,
                visitCount: Int64($0.visitCount)
            )
        }
        let updated = brLogicRecordVisit(
            url: url,
            title: title,
            visitedAt: date.timeIntervalSince1970,
            newId: UUID().uuidString.lowercased(),
            history: wireHistory,
            limit: Int64(limit)
        )
        return updated.map {
            BrowserHistoryEntry(
                id: $0.id,
                url: $0.url,
                title: $0.title,
                visitedAt: Date(timeIntervalSince1970: $0.visitedAt),
                visitCount: Int($0.visitCount)
            )
        }
    }

    public static func suggestions(
        query: String,
        openTabs: [BrowserTabRecord],
        bookmarks: [BrowserBookmark],
        savedLinks: [(id: String, title: String, url: String, site: String?)],
        history: [BrowserHistoryEntry],
        limit: Int = 8
    ) -> [BrowserOmniboxSuggestion] {
        brLogicSuggestions(
            query: query,
            openTabs: openTabs.map { BrSuggestionItemInput(id: $0.id.uuidString, url: $0.url, title: $0.title, site: nil) },
            bookmarks: bookmarks.map { BrSuggestionItemInput(id: $0.id, url: $0.url, title: $0.title, site: nil) },
            savedLinks: savedLinks.map { BrSuggestionItemInput(id: $0.id, url: $0.url, title: $0.title, site: $0.site) },
            history: history.map { BrSuggestionItemInput(id: $0.id, url: $0.url, title: $0.title, site: nil) },
            limit: Int64(limit)
        )
    }
}

// MARK: - Native Content Blocker Rules (WKContentRuleList)

public enum BrowserContentBlockerRules {
    public static let blockedDomains: [String] = [
        "doubleclick.net",
        "googlesyndication.com",
        "googleadservices.com",
        "google-analytics.com",
        "googletagmanager.com",
        "adservice.google.com",
        "pagead2.googlesyndication.com",
        "adnxs.com",
        "adsrvr.org",
        "amazon-adsystem.com",
        "criteo.com",
        "criteo.net",
        "outbrain.com",
        "taboola.com",
        "pubmatic.com",
        "rubiconproject.com",
        "openx.net",
        "casalemedia.com",
        "scorecardresearch.com",
        "quantserve.com",
        "hotjar.com",
        "fullstory.com",
        "mixpanel.com",
        "segment.io",
        "segment.com",
        "amplitude.com",
        "clarity.ms",
        "bat.bing.com",
        "connect.facebook.net",
        "analytics.tiktok.com",
        "ads.linkedin.com",
        "px.ads.linkedin.com",
        "ads-twitter.com",
        "static.ads-twitter.com",
        "moatads.com",
        "doubleverify.com",
        "adsafeprotected.com",
        "zedo.com",
        "media.net",
        "sharethrough.com",
        "revcontent.com",
        "mgid.com",
        "popads.net",
        "smartadserver.com",
        "yieldmo.com",
        "33across.com",
        "indexww.com",
        "lijit.com",
        "bidswitch.net",
        "demdex.net",
        "omtrdc.net",
        "krxd.net",
        "bluekai.com",
        "rlcdn.com",
        "tapad.com",
        "chartbeat.com",
        "chartbeat.net",
        "newrelic.com",
        "bam.nr-data.net",
        "sentry-cdn.com",
    ]

    public static func ruleListJSON(disabledHosts: [String] = []) -> String {
        brLogicContentBlockerRuleListJson(disabledHosts: disabledHosts)
    }

    public static func isAdBlockActive(globalEnabled: Bool, host: String?, disabledHosts: [String]) -> Bool {
        brLogicIsAdBlockActive(globalEnabled: globalEnabled, host: host, disabledHosts: disabledHosts)
    }
}

// MARK: - Screenshot / Clip Markdown & Readability Helpers

public typealias BrowserReadableArticle = BrReadableArticle

extension BrReadableArticle {
    public var wordCount: Int { Int(rawWordCount) }
    public var readingMinutes: Int { Int(rawReadingMinutes) }

    public init(
        title: String = "",
        byline: String? = nil,
        excerpt: String? = nil,
        textContent: String = "",
        markdown: String = "",
        wordCount: Int = 0,
        readingMinutes: Int = 0,
        url: String = ""
    ) {
        self.init(
            title: title,
            byline: byline,
            excerpt: excerpt,
            textContent: textContent,
            markdown: markdown,
            rawWordCount: Int64(wordCount),
            rawReadingMinutes: Int64(readingMinutes),
            url: url
        )
    }
}

public enum BrowserKnowledgeFormatter {
    public static func screenshotNoteBody(
        title: String,
        url: String,
        assetRef: String,
        caption: String? = nil
    ) -> String {
        brLogicScreenshotNoteBody(title: title, url: url, assetRef: assetRef, caption: caption)
    }

    public static func markdownQuote(selection: String, title: String, url: String) -> String {
        brLogicMarkdownQuote(selection: selection, title: title, url: url)
    }

    public static func extractReadableArticle(html: String, url: String = "") -> BrowserReadableArticle {
        brReadabilityExtractArticle(html: html, url: url)
    }
}
