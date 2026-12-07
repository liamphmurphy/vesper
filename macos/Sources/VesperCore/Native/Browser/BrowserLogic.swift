import Foundation
import VesperClient

// MARK: - Omnibox & URL Resolution

public enum BrowserURLResolver {
    /// Turns raw omnibox text into a navigable URL: either a direct web address or a search query.
    /// Rejects dangerous schemes (`javascript:`, `file:`, `data:`) by treating them as plain search
    /// terms or returning nil when empty.
    public static func resolve(_ raw: String, searchEngine: BrowserSearchEngine = .duckDuckGo) -> URL? {
        struct Req: Encodable {
            let raw: String
            let searchEngine: String
        }
        struct Resp: Decodable { let value: String? }
        let json = brCoreCall(
            op: "logic.resolve_url",
            inputJson: RustBridge.encode(Req(raw: raw, searchEngine: searchEngine.rawValue))
        )
        guard let str = RustBridge.decode(Resp.self, from: json)?.value else { return nil }
        return URL(string: str)
    }

    public static func isWebURL(_ url: URL) -> Bool {
        struct Req: Encodable { let value: String }
        struct Resp: Decodable { let value: Bool }
        let json = brCoreCall(op: "logic.is_web_url", inputJson: RustBridge.encode(Req(value: url.absoluteString)))
        return RustBridge.decode(Resp.self, from: json)?.value ?? false
    }

    /// Compact host label without `www.` for tabs, subtitles, and history rows.
    public static func displayHost(for urlString: String) -> String {
        struct Req: Encodable { let value: String }
        struct Resp: Decodable { let value: String }
        let json = brCoreCall(op: "logic.display_host", inputJson: RustBridge.encode(Req(value: urlString)))
        return RustBridge.decode(Resp.self, from: json)?.value ?? ""
    }

    /// Human-readable short address for unfocused omnibox display.
    public static func displayAddress(for urlString: String) -> String {
        struct Req: Encodable { let value: String }
        struct Resp: Decodable { let value: String }
        let json = brCoreCall(op: "logic.display_address", inputJson: RustBridge.encode(Req(value: urlString)))
        return RustBridge.decode(Resp.self, from: json)?.value ?? urlString
    }
}

// MARK: - Page Privacy, Redaction & Site Actions

public struct BrowserNeverShareLists: Codable, Sendable, Equatable {
    public var builtin: [String]
    public var mine: [String]

    public init(builtin: [String] = [], mine: [String] = []) {
        self.builtin = builtin
        self.mine = mine
    }
}

public struct BrowserPageShareCheck: Codable, Sendable, Equatable {
    public var ok: Bool
    public var host: String?
    public var isUserBlocked: Bool
    public var reason: String?

    public init(ok: Bool, host: String? = nil, isUserBlocked: Bool = false, reason: String? = nil) {
        self.ok = ok
        self.host = host
        self.isUserBlocked = isUserBlocked
        self.reason = reason
    }
}

public struct BrowserSiteAction: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var label: String
    public var personaId: String?
    public var prompt: String

    public init(id: String, label: String, personaId: String?, prompt: String) {
        self.id = id
        self.label = label
        self.personaId = personaId
        self.prompt = prompt
    }
}

public enum BrowserPageGuard {
    /// Lower case, no "www.", no port, no trailing dot; nil for non-hosts.
    public static func normalizeHost(_ raw: String) -> String? {
        struct Req: Encodable { let value: String }
        struct Resp: Decodable { let value: String? }
        let json = brCoreCall(op: "logic.normalize_host", inputJson: RustBridge.encode(Req(value: raw)))
        return RustBridge.decode(Resp.self, from: json)?.value
    }

    public static func isCovered(_ host: String, by entry: String) -> Bool {
        struct Req: Encodable { let a: String; let b: String }
        struct Resp: Decodable { let value: Bool }
        let json = brCoreCall(op: "logic.is_covered", inputJson: RustBridge.encode(Req(a: host, b: entry)))
        return RustBridge.decode(Resp.self, from: json)?.value ?? false
    }

    /// Mirrors `server/internal/browserext` rules so the UI
    /// disables sharing before anything leaves the webview.
    public static func shareablePage(
        url urlString: String,
        isPrivate: Bool,
        neverShare: BrowserNeverShareLists
    ) -> BrowserPageShareCheck {
        struct Req: Encodable {
            let url: String
            let isPrivate: Bool
            let neverShare: BrowserNeverShareLists
        }
        let json = brCoreCall(
            op: "logic.shareable_page",
            inputJson: RustBridge.encode(Req(url: urlString, isPrivate: isPrivate, neverShare: neverShare))
        )
        return RustBridge.decode(BrowserPageShareCheck.self, from: json)
            ?? BrowserPageShareCheck(ok: false, reason: "This isn't a web page.")
    }

    /// Equal ignoring `#fragment`, used for `until: "page"` shares.
    public static func samePage(_ a: String, _ b: String) -> Bool {
        struct Req: Encodable { let a: String; let b: String }
        struct Resp: Decodable { let value: Bool }
        let json = brCoreCall(op: "logic.same_page", inputJson: RustBridge.encode(Req(a: a, b: b)))
        return RustBridge.decode(Resp.self, from: json)?.value ?? false
    }

    /// Replaces 13–19 digit sequences passing the Luhn check with `[card number removed]`.
    public static func redactCardNumbers(_ text: String) -> String {
        struct Req: Encodable { let value: String }
        struct Resp: Decodable { let value: String }
        let json = brCoreCall(op: "logic.redact_card_numbers", inputJson: RustBridge.encode(Req(value: text)))
        return RustBridge.decode(Resp.self, from: json)?.value ?? text
    }

    public static func passesLuhn(_ digits: String) -> Bool {
        struct Req: Encodable { let value: String }
        struct Resp: Decodable { let value: Bool }
        let json = brCoreCall(op: "logic.passes_luhn", inputJson: RustBridge.encode(Req(value: digits)))
        return RustBridge.decode(Resp.self, from: json)?.value ?? false
    }

    /// Context-aware one-click persona actions (GitHub PRs/issues, YouTube videos).
    public static func siteActions(url urlString: String, personas: [BrowserExtensionPersona]) -> [BrowserSiteAction] {
        struct Req: Encodable {
            let url: String
            let personas: [BrowserExtensionPersona]
        }
        let json = brCoreCall(
            op: "logic.site_actions",
            inputJson: RustBridge.encode(Req(url: urlString, personas: personas))
        )
        return RustBridge.decode([BrowserSiteAction].self, from: json) ?? []
    }
}

// MARK: - Tab Ordering, Shortcuts & Omnibox Suggestions

public struct BrowserOmniboxSuggestion: Sendable, Equatable, Identifiable {
    public enum Kind: String, Sendable, Equatable {
        case openTab
        case bookmark
        case savedLink
        case history
    }

    public var id: String
    public var kind: Kind
    public var title: String
    public var url: String
    public var subtitle: String
    public var tabId: UUID?

    public init(id: String, kind: Kind, title: String, url: String, subtitle: String, tabId: UUID? = nil) {
        self.id = id
        self.kind = kind
        self.title = title
        self.url = url
        self.subtitle = subtitle
        self.tabId = tabId
    }
}

public enum BrowserTabListLogic {
    private struct DisplayOrderReq: Encodable { let pinnedFlags: [Bool] }
    private struct IndicesResp: Decodable { let indices: [Int] }

    /// Orders pinned tabs first, then regular tabs, preserving relative order inside each group.
    /// This matches the sidebar layout and makes `⌘⌃1`–`⌘⌃9` predictable.
    public static func displayOrder<T>(_ tabs: [T], isPinned: (T) -> Bool) -> [T] {
        let json = brCoreCall(
            op: "logic.tab_display_order",
            inputJson: RustBridge.encode(DisplayOrderReq(pinnedFlags: tabs.map(isPinned)))
        )
        guard let indices = RustBridge.decode(IndicesResp.self, from: json)?.indices else { return tabs }
        return indices.compactMap { $0 < tabs.count ? tabs[$0] : nil }
    }

    /// 1..8 selects that 1-based position; 9 selects the last tab (matching Safari & Vesper window tabs).
    public static func indexForNumberedShortcut(_ number: Int, count: Int) -> Int? {
        struct Req: Encodable { let number: Int; let count: Int }
        struct Resp: Decodable { let value: Int? }
        let json = brCoreCall(
            op: "logic.index_for_numbered_shortcut",
            inputJson: RustBridge.encode(Req(number: number, count: count))
        )
        return RustBridge.decode(Resp.self, from: json)?.value
    }

    public static func nextIndex(after current: Int?, count: Int) -> Int? {
        struct Req: Encodable { let current: Int?; let count: Int }
        struct Resp: Decodable { let value: Int? }
        let json = brCoreCall(
            op: "logic.next_index",
            inputJson: RustBridge.encode(Req(current: current, count: count))
        )
        return RustBridge.decode(Resp.self, from: json)?.value
    }

    public static func previousIndex(before current: Int?, count: Int) -> Int? {
        struct Req: Encodable { let current: Int?; let count: Int }
        struct Resp: Decodable { let value: Int? }
        let json = brCoreCall(
            op: "logic.previous_index",
            inputJson: RustBridge.encode(Req(current: current, count: count))
        )
        return RustBridge.decode(Resp.self, from: json)?.value
    }

    /// Upserts a history entry at the top of the list, incrementing visitCount and capping size.
    public static func recordVisit(
        url: String,
        title: String,
        at date: Date = Date(),
        in history: [BrowserHistoryEntry],
        limit: Int = BrowserStorage.maxHistoryEntries
    ) -> [BrowserHistoryEntry] {
        struct WireEntry: Codable {
            let id: String
            let url: String
            let title: String
            let visitedAt: Double
            let visitCount: Int
        }
        struct Req: Encodable {
            let url: String
            let title: String
            let visitedAt: Double
            let newId: String
            let history: [WireEntry]
            let limit: Int
        }
        let wireHistory = history.map {
            WireEntry(
                id: $0.id,
                url: $0.url,
                title: $0.title,
                visitedAt: $0.visitedAt.timeIntervalSince1970,
                visitCount: $0.visitCount
            )
        }
        let json = brCoreCall(
            op: "logic.record_visit",
            inputJson: RustBridge.encode(Req(
                url: url,
                title: title,
                visitedAt: date.timeIntervalSince1970,
                newId: UUID().uuidString.lowercased(),
                history: wireHistory,
                limit: limit
            ))
        )
        guard let decoded = RustBridge.decode([WireEntry].self, from: json) else { return history }
        return decoded.map {
            BrowserHistoryEntry(
                id: $0.id,
                url: $0.url,
                title: $0.title,
                visitedAt: Date(timeIntervalSince1970: $0.visitedAt),
                visitCount: $0.visitCount
            )
        }
    }

    /// Ranks matching open tabs, bookmarks, saved links, and history entries for the omnibox dropdown.
    public static func suggestions(
        query: String,
        openTabs: [BrowserTabRecord],
        bookmarks: [BrowserBookmark],
        savedLinks: [(id: String, title: String, url: String, site: String?)],
        history: [BrowserHistoryEntry],
        limit: Int = 8
    ) -> [BrowserOmniboxSuggestion] {
        struct TabWire: Encodable { let id: String; let url: String; let title: String }
        struct BookmarkWire: Encodable { let id: String; let url: String; let title: String }
        struct SavedWire: Encodable { let id: String; let title: String; let url: String; let site: String? }
        struct HistWire: Encodable { let id: String; let url: String; let title: String }
        struct Req: Encodable {
            let query: String
            let openTabs: [TabWire]
            let bookmarks: [BookmarkWire]
            let savedLinks: [SavedWire]
            let history: [HistWire]
            let limit: Int
        }
        struct SuggestionWire: Decodable {
            let id: String
            let kind: String
            let title: String
            let url: String
            let subtitle: String
            let tabId: String?
        }
        let json = brCoreCall(
            op: "logic.suggestions",
            inputJson: RustBridge.encode(Req(
                query: query,
                openTabs: openTabs.map { TabWire(id: $0.id.uuidString, url: $0.url, title: $0.title) },
                bookmarks: bookmarks.map { BookmarkWire(id: $0.id, url: $0.url, title: $0.title) },
                savedLinks: savedLinks.map { SavedWire(id: $0.id, title: $0.title, url: $0.url, site: $0.site) },
                history: history.map { HistWire(id: $0.id, url: $0.url, title: $0.title) },
                limit: limit
            ))
        )
        guard let items = RustBridge.decode([SuggestionWire].self, from: json) else { return [] }
        return items.compactMap { item in
            guard let kind = BrowserOmniboxSuggestion.Kind(rawValue: item.kind) else { return nil }
            return BrowserOmniboxSuggestion(
                id: item.id,
                kind: kind,
                title: item.title,
                url: item.url,
                subtitle: item.subtitle,
                tabId: item.tabId.flatMap(UUID.init(uuidString:))
            )
        }
    }
}

// MARK: - Native Content Blocker Rules (WKContentRuleList)

public enum BrowserContentBlockerRules {
    /// Well-known ad networks and third-party tracking hosts blocked natively by WebKit.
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

    /// Builds a valid Safari/WebKit `WKContentRuleList` JSON payload.
    /// Any host in `disabledHosts` (plus its subdomains) is exempted via `unless-domain`.
    public static func ruleListJSON(disabledHosts: [String] = []) -> String {
        struct Req: Encodable { let disabledHosts: [String] }
        struct Resp: Decodable { let value: String }
        let json = brCoreCall(
            op: "logic.content_blocker_rule_list_json",
            inputJson: RustBridge.encode(Req(disabledHosts: disabledHosts))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? "[]"
    }

    public static func isAdBlockActive(globalEnabled: Bool, host: String?, disabledHosts: [String]) -> Bool {
        struct Req: Encodable {
            let globalEnabled: Bool
            let host: String?
            let disabledHosts: [String]
        }
        struct Resp: Decodable { let value: Bool }
        let json = brCoreCall(
            op: "logic.is_ad_block_active",
            inputJson: RustBridge.encode(Req(globalEnabled: globalEnabled, host: host, disabledHosts: disabledHosts))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? false
    }
}

// MARK: - Screenshot / Clip Markdown & Readability Helpers

public struct BrowserReadableArticle: Codable, Sendable, Equatable {
    public var title: String
    public var byline: String?
    public var excerpt: String?
    public var textContent: String
    public var markdown: String
    public var wordCount: Int
    public var readingMinutes: Int
    public var url: String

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
        self.title = title
        self.byline = byline
        self.excerpt = excerpt
        self.textContent = textContent
        self.markdown = markdown
        self.wordCount = wordCount
        self.readingMinutes = readingMinutes
        self.url = url
    }
}

public enum BrowserKnowledgeFormatter {
    /// Builds the Markdown body for a Knowledge clipping note containing a captured page screenshot.
    public static func screenshotNoteBody(
        title: String,
        url: String,
        assetRef: String,
        caption: String? = nil
    ) -> String {
        struct Req: Encodable {
            let title: String
            let url: String
            let assetRef: String
            let caption: String?
        }
        struct Resp: Decodable { let value: String }
        let json = brCoreCall(
            op: "logic.screenshot_note_body",
            inputJson: RustBridge.encode(Req(title: title, url: url, assetRef: assetRef, caption: caption))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? ""
    }

    /// Formats a Markdown blockquote with source link for "Copy Markdown Quote".
    public static func markdownQuote(selection: String, title: String, url: String) -> String {
        struct Req: Encodable {
            let selection: String
            let title: String
            let url: String
        }
        struct Resp: Decodable { let value: String }
        let json = brCoreCall(
            op: "logic.markdown_quote",
            inputJson: RustBridge.encode(Req(selection: selection, title: title, url: url))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? ""
    }

    /// Extracts readable article content, metadata, clean plain text, and markdown from raw HTML
    /// using the Rust `scraper`-powered readability extractor.
    public static func extractReadableArticle(html: String, url: String = "") -> BrowserReadableArticle {
        struct Req: Encodable {
            let html: String
            let url: String
        }
        let json = brCoreCall(
            op: "readability.extract_article",
            inputJson: RustBridge.encode(Req(html: html, url: url))
        )
        return RustBridge.decode(BrowserReadableArticle.self, from: json)
            ?? BrowserReadableArticle(url: url)
    }
}
