import Foundation
import VesperClient

/// The Library's rules: tabs and navigator, uploads, reference images, tile captions and the
/// Links queue. Core logic delegated to Rust (`domains::knowledge::panels::library`).
public enum LibraryLogic {
    // MARK: Source, tabs and the sidebar navigator

    /// "yours": the person's keepsakes from chats; "projects": what agents wrote, shared with the workspace.
    public enum Source: String, Sendable { case yours, projects }

    public static let navigatorId = "library"
    public static let searchId = "library-search"

    public struct Tab: Sendable, Equatable {
        public let key: String
        public let label: String
        /// The item kind the tab lists; nil for Links and Fridge, which draw their own lists.
        public let kind: API.LibraryItemKind?
    }

    public static let keepsakeTabs: [Tab] = [
        Tab(key: "images", label: "Images", kind: .image),
        Tab(key: "videos", label: "Videos", kind: .video),
        Tab(key: "audio", label: "Audio", kind: .audio),
        Tab(key: "files", label: "Files", kind: .file),
        Tab(key: "exports", label: "Exports", kind: .export),
        Tab(key: "diagrams", label: "Diagrams", kind: .diagram),
        Tab(key: "documents", label: "Documents", kind: .document),
        Tab(key: "links", label: "Links", kind: nil),
        Tab(key: "fridge", label: "Fridge", kind: nil),
    ]

    /// The tab a `?tab=` names; an unknown or missing one is Images.
    public static func tab(_ key: String?) -> Tab {
        keepsakeTabs.first { $0.key == key } ?? keepsakeTabs[0]
    }

    // MARK: Reference images

    /// "Your reference" or "Gwen's reference" for the open image; nil when it isn't one.
    public static func referenceCaption(_ item: API.LibraryItem) -> String? {
        klLibraryReferenceCaption(
            reference: item.reference?.rawValue,
            personaId: item.referencePersonaId,
            personaName: item.referencePersonaName
        )
    }

    // MARK: Tiles

    /// What the item is called in "Remove this … from your Library?".
    public static func noun(_ kind: API.LibraryItemKind) -> String {
        klLibraryNoun(kind: kind.rawValue)
    }

    /// The one line under a file's name: "112 lines · 4 KB".
    public static func fileMeta(_ item: API.LibraryItem) -> String {
        klLibraryFileMeta(detail: item.detail, sizeBytes: Int64(item.sizeBytes))
    }

    /// The dialog's caption: "photo.png · 1.2 MB · 0:42 · Oct 30 · Your reference".
    public static func detailCaption(_ item: API.LibraryItem, now: Date = Date()) -> String {
        var parts = ["\(item.filename) · \(formatBytes(item.sizeBytes))"]
        if let ms = item.durationMs, ms > 0 { parts.append(clock(ms)) }
        parts.append(APIDate.timeline(item.createdAt, now: now))
        if let caption = referenceCaption(item) { parts.append(caption) }
        return parts.joined(separator: " · ")
    }

    /// The empty state under each kind's tab.
    public static func emptyText(_ kind: API.LibraryItemKind) -> String {
        klLibraryEmptyText(kind: kind.rawValue)
    }

    public static func embedRef(for item: API.LibraryItem) -> String {
        klLibraryEmbedRef(id: item.id, title: item.title, filename: item.filename)
    }

    // MARK: Formatting

    /// "512 B", "17 KB", "1.2 MB" (web lib/files.ts `formatBytes`).
    public static func formatBytes(_ n: Int) -> String {
        klLibraryFormatBytes(n: Int64(n))
    }

    /// "0:42", "12:05", "1:02:03" (web lib/chat-video.ts `clock`).
    public static func clock(_ ms: Int) -> String {
        klLibraryClock(ms: Int64(ms))
    }

    /// The bars a waveform draws, 0.08…1: the server's peaks resampled to `count`, or a flat line for a
    /// format it can't decode (web lib/chat-audio.ts `waveBars`).
    public static func waveBars(_ peaks: [Int]?, count: Int = 64) -> [Double] {
        klLibraryWaveBars(peaks: peaks?.map(Int64.init), count: UInt32(max(0, count)))
    }

    // MARK: Links

    public enum LinkQueue: String, Sendable, CaseIterable { case toRead = "to_read", done }
    public enum LinkFilter: String, Sendable, CaseIterable { case all, video, page }

    public static func isDone(_ item: API.LibraryItem) -> Bool { item.linkStatus == .done }

    /// The links one queue shows, filtered to videos or pages.
    public static func links(_ items: [API.LibraryItem], queue: LinkQueue, filter: LinkFilter) -> [API.LibraryItem] {
        items.filter { item in
            (queue == .done) == isDone(item) && (filter == .all || (filter == .video) == (item.videoId != nil))
        }
    }

    public static func linkCount(_ items: [API.LibraryItem], queue: LinkQueue) -> Int {
        items.filter { (queue == .done) == isDone($0) }.count
    }
}
