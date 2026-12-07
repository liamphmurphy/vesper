import Foundation
import VesperClient

/// The Library's rules: tabs and navigator, uploads, reference images, tile captions and the
/// Links queue. Core logic delegated to Rust (`domains::knowledge::panels::library`).
public enum LibraryLogic {
    // MARK: Source, tabs and the sidebar navigator

    /// "yours": the person's keepsakes from chats; "projects": what agents wrote, shared with the workspace.
    public enum Source: String, Sendable { case yours, projects }

    public static let navigatorId = "library"
    public static let sourcePickerId = "source"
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

    public static func sourceHref(_ source: Source) -> String {
        klLibrarySourceHref(source: source.rawValue)
    }

    private static func sourcePicker(_ source: Source) -> NavPicker {
        NavPicker(id: sourcePickerId, value: source.rawValue, options: [
            NavPickerOption(value: "yours", label: "Yours"),
            NavPickerOption(value: "projects", label: "From spaces"),
        ])
    }

    public static func keepsakesNavigator(tab: String) -> NavModel {
        NavModel(
            id: navigatorId, title: "Library", picker: sourcePicker(.yours),
            sections: [NavSection(id: "tabs", items: keepsakeTabs.map { NavItem(id: $0.key, title: $0.label) })],
            selectedId: tab)
    }

    /// The artifact types "From spaces" filters by, in the web's order.
    public static let artifactTabs: [(key: String, label: String)] = [
        ("all", "All"), ("prd", "PRDs"), ("spec", "Specs"), ("adr", "ADRs"), ("report", "Agent reports"),
        ("design", "Designs"), ("mockup", "Mockups"), ("note", "Wiki pages"),
    ]

    public static func artifactCount(_ counts: API.ArtifactCounts, _ key: String) -> Int? {
        switch key {
        case "all": counts.all
        case "prd": counts.prd
        case "spec": counts.spec
        case "adr": counts.adr
        case "report": counts.report
        case "design": counts.design
        case "mockup": counts.mockup
        case "note": counts.note
        default: nil
        }
    }

    /// The "From spaces" filters: what each row of the navigator selects, with counts once known.
    public static func projectDocsNavigator(type: String, counts: API.ArtifactCounts?, search: String, projectAction: NavAction? = nil) -> NavModel {
        NavModel(
            id: navigatorId, title: "Library", actions: projectAction.map { [$0] } ?? [], picker: sourcePicker(.projects),
            search: NavSearch(id: searchId, placeholder: "Search titles and contents", value: search),
            sections: [NavSection(id: "types", items: artifactTabs.map { tab in
                NavItem(id: tab.key, title: tab.label, trailing: counts.flatMap { artifactCount($0, tab.key) }.map(String.init))
            })],
            selectedId: type)
    }

    /// `/library?source=projects` with the filters that are set (type "all" and empty values are left out).
    public static func projectDocsHref(type: String?, q: String?, project: String?, id: String?) -> String {
        klLibraryProjectDocsHref(docType: type, q: q, project: project, id: id)
    }

    // MARK: Uploads

    /// The server's Library upload limit.
    public static let uploadMaxBytes = 25 * 1024 * 1024
    public static let uploadImageTypes: Set<String> = ["image/png", "image/jpeg", "image/gif", "image/webp"]
    /// What the server refuses outright: executables, installers and disk images. It checks the bytes too.
    public static let deniedExtensions = [
        ".exe", ".dll", ".msi", ".scr", ".com", ".pif", ".bat", ".cmd", ".vbs", ".lnk", ".app", ".apk", ".ipa", ".dmg",
        ".iso", ".img", ".vhd", ".vhdx", ".jar",
    ]

    /// Why a picked file can't be uploaded, or nil (web `checkLibraryUpload`).
    public static func checkUpload(name: String, type: String, size: Int) -> String? {
        klLibraryCheckUpload(name: name, mimeType: type, size: Int64(size))
    }

    // MARK: Reference images

    /// The badge for a current reference image: "You" or the persona's name; nil when it isn't one.
    public static func referenceBadge(_ item: API.LibraryItem) -> String? {
        klLibraryReferenceBadge(
            reference: item.reference?.rawValue,
            personaId: item.referencePersonaId,
            personaName: item.referencePersonaName
        )
    }

    /// "Your reference" or "Gwen's reference" for the open image; nil when it isn't one.
    public static func referenceCaption(_ item: API.LibraryItem) -> String? {
        klLibraryReferenceCaption(
            reference: item.reference?.rawValue,
            personaId: item.referencePersonaId,
            personaName: item.referencePersonaName
        )
    }

    public struct ReferenceChoice: Sendable, Equatable {
        public let key: String
        public let label: String
        public let role: API.LibraryReferenceRole
        public let personaId: String?
    }

    /// The "Use as reference" menu: the person first, then each persona, leaving out what the item
    /// already stands for.
    public static func referenceChoices(_ item: API.LibraryItem, personas: [(id: String, name: String)]) -> [ReferenceChoice] {
        klLibraryReferenceChoices(
            reference: item.reference?.rawValue,
            personaId: item.referencePersonaId,
            personas: personas.map { KlLibraryPersonaPair(id: $0.id, name: $0.name) }
        ).map { dto in
            let role: API.LibraryReferenceRole = dto.role == "persona" ? .persona : .`self`
            return ReferenceChoice(key: dto.key, label: dto.label, role: role, personaId: dto.personaId)
        }
    }

    // MARK: Tiles

    /// What the item is called in "Remove this … from your Library?".
    public static func noun(_ kind: API.LibraryItemKind) -> String {
        klLibraryNoun(kind: kind.rawValue)
    }

    /// The confirmation's explanation: a persona's item stays in its chat.
    public static func removeExplanation(_ item: API.LibraryItem) -> String? {
        klLibraryRemoveExplanation(source: item.source?.rawValue)
    }

    /// The server's per-request cap for `POST /library/bulk-delete`.
    public static let bulkDeleteLimit = 500

    /// Splits IDs into unique, non-empty batches within the bulk-delete request cap.
    public static func bulkDeleteBatches(_ ids: [String], maxBatchSize: Int = bulkDeleteLimit) -> [[String]] {
        klLibraryBulkDeleteBatches(ids: ids, maxBatchSize: UInt32(max(1, maxBatchSize)))
    }

    /// Confirmation copy for removing one or more Library items.
    public static func removeConfirmation(_ items: [API.LibraryItem]) -> (title: String, body: String?)? {
        klLibraryRemoveConfirmation(
            items: items.map { KlLibraryRemoveItem(kind: $0.kind.rawValue, source: $0.source?.rawValue) }
        ).map { ($0.title, $0.body) }
    }

    /// Confirmation copy for deleting one or more Fridge moments.
    public static func deleteMomentsConfirmation(count: Int) -> (title: String, body: String)? {
        guard let res = klLibraryDeleteMomentsConfirmation(count: Int64(count)),
              let body = res.body else { return nil }
        return (res.title, body)
    }

    /// "PY", "ZIP", "CSV": a file's type as the badge on its tile.
    public static func typeBadge(_ filename: String) -> String {
        klLibraryTypeBadge(filename: filename)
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

    /// Where an export's app lives, to link back to its source.
    public static func exportApp(_ kind: API.LibraryExportSource.Kind) -> (label: String, href: String) {
        let res = klLibraryExportApp(kind: kind.rawValue)
        return (res.label, res.href)
    }

    /// "edited since", "source deleted" or "up to date".
    public static func exportSourceNote(_ status: API.LibraryExportSource.Status) -> String {
        klLibraryExportSourceNote(status: status.rawValue)
    }

    public static func isPDF(_ contentType: String?) -> Bool {
        klLibraryIsPdf(contentType: contentType)
    }

    /// Whether a Library item can be embedded inline in a Knowledge page via `![[library:...]]`.
    public static func isKnowledgeEmbeddable(_ item: API.LibraryItem) -> Bool {
        klLibraryIsKnowledgeEmbeddable(kind: item.kind.rawValue, contentType: item.contentType)
    }

    /// Strips wikilink-breaking characters from a Library item's display name for `library:<id>/<label>`.
    public static func sanitizedEmbedLabel(_ raw: String) -> String {
        klLibrarySanitizedEmbedLabel(raw: raw)
    }

    /// The target inside `![[...]]` for a Library item, e.g. `library:<uuid>/Harbour map`.
    public static func embedRef(id: String, title: String? = nil, filename: String? = nil) -> String {
        klLibraryEmbedRef(id: id, title: title, filename: filename)
    }

    public static func embedRef(for item: API.LibraryItem) -> String {
        embedRef(id: item.id, title: item.title, filename: item.filename)
    }

    /// Full Knowledge markdown embed for a Library item, e.g. `![[library:<uuid>/Harbour map]]`.
    public static func embedMarkdown(id: String, title: String? = nil, filename: String? = nil) -> String {
        klLibraryEmbedMarkdown(id: id, title: title, filename: filename)
    }

    public static func embedMarkdown(for item: API.LibraryItem) -> String {
        "![[\(embedRef(for: item))]]"
    }

    /// Builds a client-side `KnowledgeEmbed` so the editor can render a newly inserted Library embed immediately.
    public static func knowledgeEmbed(for item: API.LibraryItem, ref: String? = nil) -> KnowledgeEmbed {
        let rawRef = ref ?? embedMarkdown(for: item)
        let embedKind: String
        switch item.kind {
        case .image: embedKind = "image"
        case .video: embedKind = "video"
        default: embedKind = "file"
        }
        return KnowledgeEmbed(
            ref: rawRef,
            kind: embedKind,
            title: item.title.isEmpty ? item.filename : item.title,
            url: contentPath(item.id),
            contentType: item.contentType,
            available: true
        )
    }

    /// Extracts a Library item UUID from a copied Vesper Library URL, such as
    /// `http://localhost:8000/api/v1/library/<uuid>/content` or `/library?tab=images&item=<uuid>`.
    public static func libraryItemID(fromURL raw: String) -> String? {
        klLibraryItemIdFromUrl(raw: raw)
    }

    /// The item's content and its download, as API paths.
    public static func contentPath(_ id: String, download: Bool = false) -> String {
        klLibraryContentPath(id: id, download: download)
    }

    public static func posterPath(_ id: String) -> String {
        klLibraryPosterPath(id: id)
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

    /// "MP3", "WAV": the file's extension, else its MIME subtype (web lib/chat-audio.ts `audioFormat`).
    public static func audioFormat(contentType: String, filename: String) -> String {
        klLibraryAudioFormat(contentType: contentType, filename: filename)
    }

    /// The bars a waveform draws, 0.08…1: the server's peaks resampled to `count`, or a flat line for a
    /// format it can't decode (web lib/chat-audio.ts `waveBars`).
    public static func waveBars(_ peaks: [Int]?, count: Int = 64) -> [Double] {
        klLibraryWaveBars(peaks: peaks?.map(Int64.init), count: UInt32(max(0, count)))
    }

    public static let speeds: [Double] = [0.75, 1, 1.25, 1.5, 2]

    /// The next playback speed after `rate`, wrapping around.
    public static func nextSpeed(_ rate: Double) -> Double {
        klLibraryNextSpeed(rate: rate)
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

    /// A saved summary as it reads on the card: without its trailing "Sources:" list or `[1]` markers.
    public static func summaryText(_ markdown: String) -> String {
        klLibrarySummaryText(markdown: markdown)
    }

    /// "youtube.com" from a URL, without "www." (web lib/web-search.ts `hostOf`).
    public static func host(_ url: String) -> String {
        klLibraryHost(url: url)
    }

    // MARK: Artifacts ("From spaces")

    /// "ADR-012 · Postgres partitioning" for numbered types (web `artifactTitle`).
    public static func artifactTitle(title: String, displayId: String?) -> String {
        klLibraryArtifactTitle(title: title, displayId: displayId)
    }

    /// "PDF", "PNG" from a content type or filename (web lib/files.ts `fileKind`).
    public static func fileKind(contentType: String, filename: String?) -> String {
        klLibraryFileKind(contentType: contentType, filename: filename)
    }

    /// A list row's second line: "v3 · 9 sections", "Generated · 5 sections", "PNG · 17 KB" (web `artifactMeta`).
    public static func artifactMeta(_ a: API.ArtifactSummary) -> String {
        let c = a.content
        return klLibraryArtifactMeta(input: KlLibraryArtifactMetaInput(
            contentKind: c.kind.rawValue,
            contentType: c.contentType,
            filename: c.filename,
            sizeBytes: Int64(c.sizeBytes),
            sections: Int64(c.sections),
            artifactType: a.type.rawValue,
            authorType: a.author.type.rawValue,
            versionLabel: a.versionLabel
        ))
    }

    /// The outline sections a preview lists: H2s when the doc has a single H1 title, else the top level.
    public static func visibleOutline(_ outline: [API.OutlineSection]) -> [API.OutlineSection] {
        let h1s = outline.filter { $0.level == 1 }.count
        let level = h1s <= 1 && outline.contains { $0.level == 2 } ? 2 : 1
        return outline.filter { $0.level == level }
    }

    /// The types an artifact can be uploaded as, with their labels.
    public static let uploadTypes: [(type: API.ArtifactType, label: String)] = [
        (.prd, "PRD"), (.spec, "Spec"), (.adr, "ADR"), (.report, "Report"), (.design, "Design"), (.mockup, "Mockup (.svg)"),
    ]

    /// The best guess of an artifact's type from its filename; people can change it before uploading.
    public static func guessType(name: String, mime: String) -> API.ArtifactType {
        API.ArtifactType(rawValue: klLibraryGuessType(name: name, mime: mime))
    }

    public static func isSVGFile(name: String, mime: String) -> Bool {
        klLibraryIsSvgFile(name: name, mime: mime)
    }

    /// A new mockup's starting SVG: a 1280×800 wireframe titled `title` (web lib/mockup.ts `blankWireframe`).
    public static func blankWireframe(title: String) -> String {
        klLibraryBlankWireframe(title: title)
    }
}
