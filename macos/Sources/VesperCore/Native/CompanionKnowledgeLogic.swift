import Foundation
import VesperClient

/// The iPhone companion's Knowledge tab and its Learn and Library screens: which pages are inbox
/// captures, how a page body is split and linked for the reader, what a save's response means, how
/// the flashcard queue advances, and how Library items are filtered.
public enum CompanionKnowledgeLogic {
    // MARK: - Pages

    public enum Pages {
        /// Where `POST /knowledge/capture` files a capture (server `Inbox/<title> <id>`).
        public static let inboxFolder = "Inbox"

        public static func isInboxCapture(_ path: String) -> Bool {
            ccCompKnowledgeIsInboxCapture(path: path)
        }

        public static func inboxCaptures(_ rows: [KnowledgePageRow]) -> [KnowledgePageRow] {
            ccCompKnowledgeInboxCaptureIndices(rows: rustRows(rows)).map { rows[Int($0)] }
        }

        /// The most recently changed pages, leaving out inbox captures (they have their own section).
        public static func recent(_ rows: [KnowledgePageRow], limit: Int = 8) -> [KnowledgePageRow] {
            ccCompKnowledgeRecentIndices(rows: rustRows(rows), limit: Int64(limit)).map { rows[Int($0)] }
        }

        public static func newestFirst(_ rows: [KnowledgePageRow]) -> [KnowledgePageRow] {
            ccCompKnowledgeNewestFirstIndices(rows: rustRows(rows)).map { rows[Int($0)] }
        }

        /// Folders a capture can be filed into: every existing folder except the Inbox itself.
        public static func fileTargets(_ rows: [KnowledgePageRow]) -> [String] {
            ccCompKnowledgeFileTargets(
                folderPaths: KnowledgeShellLogic.folderPaths(in: KnowledgeShellLogic.buildTree(from: rows))
            )
        }

        /// The folder typed or picked for "File into folder", or nil when it would leave the page in the Inbox.
        public static func fileFolder(_ raw: String) -> String? {
            ccCompKnowledgeFileFolder(raw: raw)
        }

        /// Today's daily-note date on the phone's calendar; the server would otherwise use UTC's date.
        public static func dailyNoteDate(now: Date = Date(), timeZone: TimeZone = .current) -> String {
            var calendar = Calendar(identifier: .gregorian)
            calendar.timeZone = timeZone
            let parts = calendar.dateComponents([.year, .month, .day], from: now)
            return String(format: "%04d-%02d-%02d", parts.year ?? 0, parts.month ?? 0, parts.day ?? 0)
        }

        public struct Property: Sendable, Equatable, Identifiable {
            public var id: String { key }
            public var key: String
            public var value: String
        }

        /// A page's frontmatter as one line per property, sorted by key, without tags and empty values.
        public static func properties(_ properties: [String: JSONValue]) -> [Property] {
            let json = (try? JSONEncoder().encode(properties)).flatMap { String(data: $0, encoding: .utf8) } ?? "{}"
            return ccCompKnowledgeFormatPropertiesJson(propertiesJson: json).map {
                Property(key: $0.key, value: $0.value)
            }
        }

        fileprivate static func rustRows(_ rows: [KnowledgePageRow]) -> [CcCompKnowledgeRowInput] {
            rows.map {
                CcCompKnowledgeRowInput(id: $0.id, title: $0.title, path: $0.path, updatedAt: $0.updatedAt)
            }
        }
    }

    // MARK: - Reader

    public enum Reader {
        public enum Block: Sendable, Equatable {
            case markdown(String)
            /// An embedded image the API serves (`/api/v1/...`), drawn in place of its `![[…]]` line.
            case image(path: String, title: String)
        }

        /// Splits a page body so each `![[…]]` line that embeds a raster image becomes an image block
        /// (SVGs stay links: the phone's image decoder can't draw them). Lines inside code fences are left alone.
        public static func blocks(_ markdown: String, embeds: [KnowledgeEmbed]) -> [Block] {
            let rustEmbeds = embeds.map {
                CcCompKnowledgeEmbedInput(
                    embedRef: $0.ref,
                    isImageEmbed: $0.isImageEmbed,
                    title: $0.title,
                    url: $0.url,
                    contentType: $0.contentType
                )
            }
            return ccCompKnowledgeReaderBlocks(markdown: markdown, embeds: rustEmbeds).map { block in
                switch block {
                case .markdown(let text): .markdown(text)
                case .image(let path, let title): .image(path: path, title: title)
                }
            }
        }
    }

    // MARK: - Wikilinks

    public enum Wikilinks {
        /// The scheme the reader's link handler intercepts to open a page instead of a browser.
        public static let scheme = "vesper-wikilink"

        /// Rewrites `[[Target]]`, `[[Target|Alias]]` and `![[Target]]` as markdown links the reader can
        /// tap, leaving code fences and inline code untouched.
        public static func linkified(_ markdown: String) -> String {
            ccCompKnowledgeLinkified(markdown: markdown)
        }

        /// The link target a tapped reader link carries, or nil for an ordinary URL.
        public static func target(from url: URL) -> String? {
            ccCompKnowledgeWikilinkTarget(url: url.absoluteString)
        }

        /// The page a link target names, matched like the desktop: full path, then a path ending in
        /// the target, then title, ignoring case, a `.md` suffix and any `#heading` or `^block` part.
        public static func resolve(_ target: String, in rows: [KnowledgePageRow]) -> KnowledgePageRow? {
            guard let idx = ccCompKnowledgeResolveWikilink(target: target, rows: Pages.rustRows(rows)) else {
                return nil
            }
            return rows[Int(idx)]
        }
    }

    // MARK: - Editing

    public enum Editing {
        public enum SaveResult: Sendable, Equatable {
            /// The page now reads exactly what was sent.
            case saved
            /// The server kept the edit as a suggestion waiting for review.
            case suggested
            /// The server answered but the body isn't what was sent and nothing waits for review.
            case notApplied
        }

        public static func result(sentBody: String, page: KnowledgePage) -> SaveResult {
            switch ccCompKnowledgeSaveResult(sentBody: sentBody, pageBody: page.bodyMd, hasReviews: !page.reviews.isEmpty) {
            case .saved: .saved
            case .suggested: .suggested
            case .notApplied: .notApplied
            }
        }

        /// Why a save failed, worded for the phone. The server refuses a stale base version and a
        /// paused page with 409.
        public static func failureMessage(_ error: Error) -> String {
            guard let apiError = error as? APIError else { return error.localizedDescription }
            if case .http(let status, let message) = apiError,
               let custom = ccCompKnowledgeFailureMessage(httpStatus: Int64(status), message: message)
            {
                return custom
            }
            return apiError.userMessage
        }

        public static func isConflict(_ error: Error) -> Bool {
            if case .http(let status, let message)? = error as? APIError {
                return ccCompKnowledgeIsConflict(httpStatus: Int64(status), message: message)
            }
            return false
        }
    }

    // MARK: - Flashcards

    public enum Cards {
        /// Decks that hold cards, by name, for the deck filter.
        public static func decks(_ stats: RetentionStats) -> [RetentionDeckSummary] {
            let indices = ccCompKnowledgeFilterDeckIndices(decks: rustDecks(stats.decks))
            return indices.map { stats.decks[Int($0)] }
        }

        /// Cards due now across every deck, or in one deck.
        public static func dueCount(_ stats: RetentionStats, deck: String?) -> Int {
            Int(ccCompKnowledgeDueCount(dueNow: Int64(stats.dueNow), decks: rustDecks(stats.decks), deck: deck))
        }

        /// The queue once a card is rated: the card leaves it, even when "Again" brings it back
        /// minutes later (the next fetch picks it up then).
        public static func afterReview(_ queue: [RetentionQueueItem], cardId: String) -> [RetentionQueueItem] {
            let indices = ccCompKnowledgeAfterReviewIndices(cardIds: queue.map(\.card.id), cardId: cardId)
            return indices.map { queue[Int($0)] }
        }

        /// The counts after one review, so the header drops without waiting for a refetch.
        public static func statsAfterReview(_ stats: RetentionStats, deck: String) -> RetentionStats {
            var next = stats
            next.dueNow = max(0, next.dueNow - 1)
            next.reviewedToday += 1
            if let index = next.decks.firstIndex(where: { $0.name == deck }) {
                next.decks[index].due = max(0, next.decks[index].due - 1)
            }
            return next
        }

        /// Time spent on a card for FSRS stats, capped so a phone left on a card doesn't skew them.
        public static func durationMs(shownAt: Date, ratedAt: Date, cap: TimeInterval = 300) -> Int {
            Int(ccCompKnowledgeReviewDurationMs(
                shownEpochSecs: shownAt.timeIntervalSince1970,
                ratedEpochSecs: ratedAt.timeIntervalSince1970,
                capSecs: cap
            ))
        }

        private static func rustDecks(_ decks: [RetentionDeckSummary]) -> [CcCompDeckSummaryInput] {
            decks.map { CcCompDeckSummaryInput(name: $0.name, total: Int64($0.total), due: Int64($0.due)) }
        }
    }

    // MARK: - Library

    public enum Library {
        public enum Filter: String, CaseIterable, Sendable, Identifiable {
            case all, images, links, videos, audio, files, documents, diagrams, exports

            public var id: String { rawValue }

            private var rust: CcCompLibraryFilter {
                switch self {
                case .all: .all
                case .images: .images
                case .links: .links
                case .videos: .videos
                case .audio: .audio
                case .files: .files
                case .documents: .documents
                case .diagrams: .diagrams
                case .exports: .exports
                }
            }

            public var label: String {
                ccCompKnowledgeLibraryFilterLabel(filter: rust)
            }

            /// The `kind` the list endpoint filters by; nil lists everything.
            public var kind: API.LibraryItemKind? {
                ccCompKnowledgeLibraryFilterKind(filter: rust).map(API.LibraryItemKind.init(rawValue:))
            }
        }

        /// Appends a fetched page of items, dropping any already listed (items shift between pages
        /// when something new arrives while scrolling).
        public static func merged(_ existing: [API.LibraryItem], _ page: [API.LibraryItem]) -> [API.LibraryItem] {
            let newIndices = ccCompKnowledgeLibraryMergedNewIndices(
                existingIds: existing.map(\.id),
                pageIds: page.map(\.id)
            )
            return existing + newIndices.map { page[Int($0)] }
        }

        /// Items whose title, filename or site contains the search text.
        public static func matching(_ items: [API.LibraryItem], search: String) -> [API.LibraryItem] {
            let indices = ccCompKnowledgeLibraryMatchingIndices(
                items: items.map { CcCompLibraryItemInput(title: $0.title, filename: $0.filename, site: $0.site) },
                search: search
            )
            return indices.map { items[Int($0)] }
        }

        /// Raster images open in the phone's image viewer; SVG diagrams and everything else are
        /// downloaded and shown with Quick Look.
        public static func opensAsImage(_ item: API.LibraryItem) -> Bool {
            ccCompKnowledgeLibraryOpensAsImage(contentType: item.contentType)
        }

        /// The web address a saved link opens, when it's an http(s) URL.
        public static func linkURL(_ item: API.LibraryItem) -> URL? {
            ccCompKnowledgeLibraryLinkUrl(url: item.url).flatMap(URL.init(string:))
        }
    }
}
