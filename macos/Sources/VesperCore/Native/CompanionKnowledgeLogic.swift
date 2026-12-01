import Foundation

/// The iPhone companion's Knowledge tab and its Learn and Library screens: which pages are inbox
/// captures, how a page body is split and linked for the reader, what a save's response means, how
/// the flashcard queue advances, and how Library items are filtered.
public enum CompanionKnowledgeLogic {
    // MARK: - Pages

    public enum Pages {
        /// Where `POST /knowledge/capture` files a capture (server `Inbox/<title> <id>`).
        public static let inboxFolder = "Inbox"

        /// Properties the reader doesn't list: tags get their own row and `zettel_id` is bookkeeping.
        private static let hiddenPropertyKeys: Set<String> = ["tags", "zettel_id"]

        public static func isInboxCapture(_ path: String) -> Bool {
            path.hasPrefix(inboxFolder + "/")
        }

        public static func inboxCaptures(_ rows: [KnowledgePageRow]) -> [KnowledgePageRow] {
            newestFirst(rows.filter { isInboxCapture($0.path) })
        }

        /// The most recently changed pages, leaving out inbox captures (they have their own section).
        public static func recent(_ rows: [KnowledgePageRow], limit: Int = 8) -> [KnowledgePageRow] {
            Array(newestFirst(rows.filter { !isInboxCapture($0.path) }).prefix(max(0, limit)))
        }

        public static func newestFirst(_ rows: [KnowledgePageRow]) -> [KnowledgePageRow] {
            rows.sorted { lhs, rhs in
                let l = APIDate.parse(lhs.updatedAt) ?? .distantPast
                let r = APIDate.parse(rhs.updatedAt) ?? .distantPast
                if l != r { return l > r }
                return lhs.id < rhs.id
            }
        }

        /// Folders a capture can be filed into: every existing folder except the Inbox itself.
        public static func fileTargets(_ rows: [KnowledgePageRow]) -> [String] {
            KnowledgeShellLogic.folderPaths(in: KnowledgeShellLogic.buildTree(from: rows))
                .filter { $0 != inboxFolder && !$0.hasPrefix(inboxFolder + "/") }
                .sorted { $0.localizedStandardCompare($1) == .orderedAscending }
        }

        /// The folder typed or picked for "File into folder", or nil when it would leave the page in the Inbox.
        public static func fileFolder(_ raw: String) -> String? {
            let folder = KnowledgeShellLogic.normalizeFolderPath(raw.trimmingCharacters(in: .whitespacesAndNewlines))
            guard !folder.isEmpty, folder != inboxFolder, !folder.hasPrefix(inboxFolder + "/") else { return nil }
            return folder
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
            properties
                .filter { !hiddenPropertyKeys.contains($0.key) }
                .compactMap { key, value in
                    let text = display(value)
                    return text.isEmpty ? nil : Property(key: key, value: text)
                }
                .sorted { $0.key.localizedStandardCompare($1.key) == .orderedAscending }
        }

        static func display(_ value: JSONValue) -> String {
            switch value {
            case .null: return ""
            case .bool(let b): return b ? "Yes" : "No"
            case .int(let i): return String(i)
            case .double(let d): return d == d.rounded() && abs(d) < 1e15 ? String(Int(d)) : String(d)
            case .string(let s): return s.trimmingCharacters(in: .whitespacesAndNewlines)
            case .array(let items): return items.map(display).filter { !$0.isEmpty }.joined(separator: ", ")
            case .object(let fields): return fields.isEmpty ? "" : "{…}"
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
            var images: [String: KnowledgeEmbed] = [:]
            for embed in embeds where embed.isImageEmbed {
                let svg = (embed.contentType ?? "").lowercased().contains("svg") || embed.ref.lowercased().contains(".svg")
                if !svg, let url = embed.url, url.hasPrefix("/api/") { images[embed.ref] = embed }
            }
            var blocks: [Block] = []
            var buffer: [String] = []
            var inFence = false
            func flush() {
                let text = buffer.joined(separator: "\n")
                if !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { blocks.append(.markdown(text)) }
                buffer.removeAll()
            }
            for line in markdown.components(separatedBy: "\n") {
                let trimmed = line.trimmingCharacters(in: .whitespaces)
                if trimmed.hasPrefix("```") || trimmed.hasPrefix("~~~") { inFence.toggle() }
                if !inFence, let embed = images[trimmed], let url = embed.url {
                    flush()
                    blocks.append(.image(path: url, title: embed.title ?? ""))
                } else {
                    buffer.append(line)
                }
            }
            flush()
            return blocks
        }
    }

    // MARK: - Wikilinks

    public enum Wikilinks {
        /// The scheme the reader's link handler intercepts to open a page instead of a browser.
        public static let scheme = "vesper-wikilink"

        /// Rewrites `[[Target]]`, `[[Target|Alias]]` and `![[Target]]` as markdown links the reader can
        /// tap, leaving code fences and inline code untouched.
        public static func linkified(_ markdown: String) -> String {
            var inFence = false
            return markdown.components(separatedBy: "\n").map { line -> String in
                let trimmed = line.trimmingCharacters(in: .whitespaces)
                if trimmed.hasPrefix("```") || trimmed.hasPrefix("~~~") {
                    inFence.toggle()
                    return line
                }
                return inFence ? line : linkifiedLine(line)
            }.joined(separator: "\n")
        }

        private static func linkifiedLine(_ line: String) -> String {
            var out = ""
            var rest = Substring(line)
            var inCode = false
            while !rest.isEmpty {
                if rest.first == "`" {
                    inCode.toggle()
                    out.append("`")
                    rest = rest.dropFirst()
                    continue
                }
                if !inCode, let link = leadingWikilink(rest) {
                    out += link.markdown
                    rest = rest.dropFirst(link.length)
                    continue
                }
                out.append(rest.first!)
                rest = rest.dropFirst()
            }
            return out
        }

        private static func leadingWikilink(_ text: Substring) -> (markdown: String, length: Int)? {
            let embed = text.hasPrefix("![[")
            guard embed || text.hasPrefix("[[") else { return nil }
            let open = embed ? 3 : 2
            let body = text.dropFirst(open)
            guard let close = body.range(of: "]]") else { return nil }
            let inner = String(body[..<close.lowerBound])
            guard !inner.isEmpty, !inner.contains("\n"), !inner.contains("[") else { return nil }
            let parts = inner.split(separator: "|", maxSplits: 1, omittingEmptySubsequences: false).map(String.init)
            let target = parts[0].trimmingCharacters(in: .whitespaces)
            guard !target.isEmpty else { return nil }
            let alias = parts.count > 1 ? parts[1].trimmingCharacters(in: .whitespaces) : ""
            let label = alias.isEmpty ? target : alias
            let encoded = target.addingPercentEncoding(withAllowedCharacters: .alphanumerics) ?? target
            let length = open + inner.count + 2
            return ("[\(escapeLabel(label))](\(scheme):\(encoded))", length)
        }

        private static func escapeLabel(_ label: String) -> String {
            var out = ""
            for ch in label {
                if "[]\\*_`".contains(ch) { out.append("\\") }
                out.append(ch)
            }
            return out
        }

        /// The link target a tapped reader link carries, or nil for an ordinary URL.
        public static func target(from url: URL) -> String? {
            guard url.scheme == scheme else { return nil }
            let raw = String(url.absoluteString.dropFirst(scheme.count + 1))
            let target = raw.removingPercentEncoding ?? raw
            return target.isEmpty ? nil : target
        }

        /// The page a link target names, matched like the desktop: full path, then a path ending in
        /// the target, then title, ignoring case, a `.md` suffix and any `#heading` or `^block` part.
        public static func resolve(_ target: String, in rows: [KnowledgePageRow]) -> KnowledgePageRow? {
            var name = target
            if let cut = name.firstIndex(where: { $0 == "#" || $0 == "^" }) { name = String(name[..<cut]) }
            name = name.trimmingCharacters(in: .whitespaces)
            if name.lowercased().hasSuffix(".md") { name = String(name.dropLast(3)) }
            let wanted = name.lowercased()
            guard !wanted.isEmpty else { return nil }

            if let hit = rows.first(where: { $0.path.lowercased() == wanted }) { return hit }
            let suffixHits = rows.filter { $0.path.lowercased().hasSuffix("/" + wanted) }
            if let hit = suffixHits.min(by: { $0.path.count < $1.path.count }) { return hit }
            return rows.first { $0.title.lowercased() == wanted }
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
            let normalize = { (s: String) in s.trimmingCharacters(in: .whitespacesAndNewlines) }
            if normalize(page.bodyMd ?? "") == normalize(sentBody) { return .saved }
            return page.reviews.isEmpty ? .notApplied : .suggested
        }

        /// Why a save failed, worded for the phone. The server refuses a stale base version and a
        /// paused page with 409.
        public static func failureMessage(_ error: Error) -> String {
            guard let apiError = error as? APIError else { return error.localizedDescription }
            if case .http(409, let message) = apiError {
                let lower = message.lowercased()
                if lower.contains("changed since") {
                    return "This page changed since you opened it. Your text is kept: copy it, reload the page, then edit again."
                }
                if lower.contains("paused") {
                    return "Edits are paused on this page. Unpause it in Vesper on your Mac to save."
                }
            }
            return apiError.userMessage
        }

        public static func isConflict(_ error: Error) -> Bool {
            if case .http(409, let message)? = error as? APIError {
                return message.lowercased().contains("changed since")
            }
            return false
        }
    }

    // MARK: - Flashcards

    public enum Cards {
        /// Decks that hold cards, by name, for the deck filter.
        public static func decks(_ stats: RetentionStats) -> [RetentionDeckSummary] {
            stats.decks
                .filter { $0.total > 0 && !$0.name.isEmpty }
                .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
        }

        /// Cards due now across every deck, or in one deck.
        public static func dueCount(_ stats: RetentionStats, deck: String?) -> Int {
            guard let deck else { return stats.dueNow }
            return stats.decks.first { $0.name == deck }?.due ?? 0
        }

        /// The queue once a card is rated: the card leaves it, even when "Again" brings it back
        /// minutes later (the next fetch picks it up then).
        public static func afterReview(_ queue: [RetentionQueueItem], cardId: String) -> [RetentionQueueItem] {
            guard let index = queue.firstIndex(where: { $0.card.id == cardId }) else { return queue }
            var next = queue
            next.remove(at: index)
            return next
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
            Int((min(max(0, ratedAt.timeIntervalSince(shownAt)), cap) * 1000).rounded())
        }
    }

    // MARK: - Library

    public enum Library {
        public enum Filter: String, CaseIterable, Sendable, Identifiable {
            case all, images, links, videos, audio, files, documents, diagrams, exports

            public var id: String { rawValue }

            public var label: String {
                switch self {
                case .all: "All"
                case .images: "Images"
                case .links: "Links"
                case .videos: "Videos"
                case .audio: "Audio"
                case .files: "Files"
                case .documents: "Documents"
                case .diagrams: "Diagrams"
                case .exports: "Exports"
                }
            }

            /// The `kind` the list endpoint filters by; nil lists everything.
            public var kind: API.LibraryItemKind? {
                switch self {
                case .all: nil
                case .images: .image
                case .links: .link
                case .videos: .video
                case .audio: .audio
                case .files: .file
                case .documents: .document
                case .diagrams: .diagram
                case .exports: .export
                }
            }
        }

        /// Appends a fetched page of items, dropping any already listed (items shift between pages
        /// when something new arrives while scrolling).
        public static func merged(_ existing: [API.LibraryItem], _ page: [API.LibraryItem]) -> [API.LibraryItem] {
            var seen = Set(existing.map(\.id))
            return existing + page.filter { seen.insert($0.id).inserted }
        }

        /// Items whose title, filename or site contains the search text.
        public static func matching(_ items: [API.LibraryItem], search: String) -> [API.LibraryItem] {
            let query = search.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !query.isEmpty else { return items }
            return items.filter { item in
                [item.title, item.filename, item.site ?? ""].contains {
                    $0.range(of: query, options: [.caseInsensitive, .diacriticInsensitive]) != nil
                }
            }
        }

        /// Raster images open in the phone's image viewer; SVG diagrams and everything else are
        /// downloaded and shown with Quick Look.
        public static func opensAsImage(_ item: API.LibraryItem) -> Bool {
            let type = item.contentType.lowercased()
            return type.hasPrefix("image/") && !type.contains("svg")
        }

        /// The web address a saved link opens, when it's an http(s) URL.
        public static func linkURL(_ item: API.LibraryItem) -> URL? {
            guard let raw = item.url, let url = URL(string: raw), let scheme = url.scheme?.lowercased(),
                  scheme == "http" || scheme == "https" else { return nil }
            return url
        }
    }
}
