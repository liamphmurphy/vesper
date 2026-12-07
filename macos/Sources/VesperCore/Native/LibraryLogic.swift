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

    private struct StrReq: Encodable { let text: String }
    private struct TextRes: Decodable { let text: String }
    private struct OptTextRes: Decodable { let text: String? }
    private struct HrefRes: Decodable { let href: String }
    private struct PathRes: Decodable { let path: String }
    private struct BoolRes: Decodable { let result: Bool }
    private struct ErrRes: Decodable { let error: String? }
    private struct BadgeRes: Decodable { let badge: String? }
    private struct CaptionRes: Decodable { let caption: String? }
    private struct IdRes: Decodable { let id: String? }
    private struct HostRes: Decodable { let host: String }
    private struct RateRes: Decodable { let rate: Double }
    private struct TypeRes: Decodable { let type: String }
    private struct SvgRes: Decodable { let svg: String }
    private struct ExportAppRes: Decodable { let label: String; let href: String }
    private struct ProjectDocsHrefReq: Encodable { let docType: String?; let q: String?; let project: String?; let id: String? }
    private struct CheckUploadReq: Encodable { let name: String; let mimeType: String; let size: Int }
    private struct RefBadgeReq: Encodable { let reference: String?; let personaId: String?; let personaName: String? }
    private struct PersonaDTO: Encodable { let id: String; let name: String }
    private struct RefChoicesReq: Encodable { let reference: String?; let personaId: String?; let personas: [PersonaDTO] }
    private struct RefChoiceDTO: Decodable { let key: String; let label: String; let role: String; let personaId: String? }
    private struct BatchesReq: Encodable { let ids: [String]; let maxBatchSize: Int }
    private struct RemoveItemDTO: Encodable { let kind: String; let source: String? }
    private struct RemoveConfReq: Encodable { let items: [RemoveItemDTO] }
    private struct ConfRes: Decodable { let title: String; let body: String? }
    private struct CountReq: Encodable { let count: Int }
    private struct FileMetaReq: Encodable { let detail: String?; let sizeBytes: Int }
    private struct EmbeddableReq: Encodable { let kind: String; let contentType: String? }
    private struct EmbedRefReq: Encodable { let id: String; let title: String?; let filename: String? }
    private struct ContentPathReq: Encodable { let id: String; let download: Bool }
    private struct NumReq: Encodable { let n: Int }
    private struct AudioFmtReq: Encodable { let contentType: String; let filename: String }
    private struct WaveBarsReq: Encodable { let peaks: [Int]?; let count: Int }
    private struct RateReq: Encodable { let rate: Double }
    private struct ArtifactTitleReq: Encodable { let title: String; let displayId: String? }
    private struct FileKindReq: Encodable { let contentType: String; let filename: String? }
    private struct ArtifactMetaReq: Encodable {
        let contentKind: String; let contentType: String; let filename: String?
        let sizeBytes: Int; let sections: Int; let artifactType: String
        let authorType: String; let versionLabel: String?
    }
    private struct NameMimeReq: Encodable { let name: String; let mime: String }

    /// The tab a `?tab=` names; an unknown or missing one is Images.
    public static func tab(_ key: String?) -> Tab {
        keepsakeTabs.first { $0.key == key } ?? keepsakeTabs[0]
    }

    public static func sourceHref(_ source: Source) -> String {
        let json = knPanelsCall(op: "library.source_href", inputJson: RustBridge.encode(StrReq(text: source.rawValue)))
        return RustBridge.decode(HrefRes.self, from: json)?.href ?? "/library"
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
        let json = knPanelsCall(
            op: "library.project_docs_href",
            inputJson: RustBridge.encode(ProjectDocsHrefReq(docType: type, q: q, project: project, id: id))
        )
        return RustBridge.decode(HrefRes.self, from: json)?.href ?? "/library?source=projects"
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
        let json = knPanelsCall(
            op: "library.check_upload",
            inputJson: RustBridge.encode(CheckUploadReq(name: name, mimeType: type, size: size))
        )
        return RustBridge.decode(ErrRes.self, from: json)?.error
    }

    // MARK: Reference images

    /// The badge for a current reference image: "You" or the persona's name; nil when it isn't one.
    public static func referenceBadge(_ item: API.LibraryItem) -> String? {
        let json = knPanelsCall(
            op: "library.reference_badge",
            inputJson: RustBridge.encode(RefBadgeReq(
                reference: item.reference?.rawValue,
                personaId: item.referencePersonaId,
                personaName: item.referencePersonaName
            ))
        )
        return RustBridge.decode(BadgeRes.self, from: json)?.badge
    }

    /// "Your reference" or "Gwen's reference" for the open image; nil when it isn't one.
    public static func referenceCaption(_ item: API.LibraryItem) -> String? {
        let json = knPanelsCall(
            op: "library.reference_caption",
            inputJson: RustBridge.encode(RefBadgeReq(
                reference: item.reference?.rawValue,
                personaId: item.referencePersonaId,
                personaName: item.referencePersonaName
            ))
        )
        return RustBridge.decode(CaptionRes.self, from: json)?.caption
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
        let req = RefChoicesReq(
            reference: item.reference?.rawValue,
            personaId: item.referencePersonaId,
            personas: personas.map { PersonaDTO(id: $0.id, name: $0.name) }
        )
        let json = knPanelsCall(op: "library.reference_choices", inputJson: RustBridge.encode(req))
        return RustBridge.decode([RefChoiceDTO].self, from: json, fallback: []).compactMap { dto in
            let role: API.LibraryReferenceRole = dto.role == "persona" ? .persona : .`self`
            return ReferenceChoice(key: dto.key, label: dto.label, role: role, personaId: dto.personaId)
        }
    }

    // MARK: Tiles

    /// What the item is called in "Remove this … from your Library?".
    public static func noun(_ kind: API.LibraryItemKind) -> String {
        let json = knPanelsCall(op: "library.noun", inputJson: RustBridge.encode(StrReq(text: kind.rawValue)))
        return RustBridge.decode(TextRes.self, from: json)?.text ?? "image"
    }

    /// The confirmation's explanation: a persona's item stays in its chat.
    public static func removeExplanation(_ item: API.LibraryItem) -> String? {
        let json = knPanelsCall(
            op: "library.remove_explanation",
            inputJson: RustBridge.encode(StrReq(text: item.source?.rawValue ?? ""))
        )
        return RustBridge.decode(OptTextRes.self, from: json)?.text
    }

    /// The server's per-request cap for `POST /library/bulk-delete`.
    public static let bulkDeleteLimit = 500

    /// Splits IDs into unique, non-empty batches within the bulk-delete request cap.
    public static func bulkDeleteBatches(_ ids: [String], maxBatchSize: Int = bulkDeleteLimit) -> [[String]] {
        let json = knPanelsCall(
            op: "library.bulk_delete_batches",
            inputJson: RustBridge.encode(BatchesReq(ids: ids, maxBatchSize: max(1, maxBatchSize)))
        )
        return RustBridge.decode([[String]].self, from: json, fallback: [])
    }

    /// Confirmation copy for removing one or more Library items.
    public static func removeConfirmation(_ items: [API.LibraryItem]) -> (title: String, body: String?)? {
        let req = RemoveConfReq(items: items.map { RemoveItemDTO(kind: $0.kind.rawValue, source: $0.source?.rawValue) })
        let json = knPanelsCall(op: "library.remove_confirmation", inputJson: RustBridge.encode(req))
        guard let res = RustBridge.decode(ConfRes?.self, from: json) ?? nil else { return nil }
        return (res.title, res.body)
    }

    /// Confirmation copy for deleting one or more Fridge moments.
    public static func deleteMomentsConfirmation(count: Int) -> (title: String, body: String)? {
        let json = knPanelsCall(op: "library.delete_moments_confirmation", inputJson: RustBridge.encode(CountReq(count: count)))
        guard let res = RustBridge.decode(ConfRes?.self, from: json) ?? nil, let body = res.body else { return nil }
        return (res.title, body)
    }

    /// "PY", "ZIP", "CSV": a file's type as the badge on its tile.
    public static func typeBadge(_ filename: String) -> String {
        let json = knPanelsCall(op: "library.type_badge", inputJson: RustBridge.encode(StrReq(text: filename)))
        return RustBridge.decode(TextRes.self, from: json)?.text ?? "FILE"
    }

    /// The one line under a file's name: "112 lines · 4 KB".
    public static func fileMeta(_ item: API.LibraryItem) -> String {
        let json = knPanelsCall(
            op: "library.file_meta",
            inputJson: RustBridge.encode(FileMetaReq(detail: item.detail, sizeBytes: item.sizeBytes))
        )
        return RustBridge.decode(TextRes.self, from: json)?.text ?? ""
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
        let json = knPanelsCall(op: "library.empty_text", inputJson: RustBridge.encode(StrReq(text: kind.rawValue)))
        return RustBridge.decode(TextRes.self, from: json)?.text ?? ""
    }

    /// Where an export's app lives, to link back to its source.
    public static func exportApp(_ kind: API.LibraryExportSource.Kind) -> (label: String, href: String) {
        let json = knPanelsCall(op: "library.export_app", inputJson: RustBridge.encode(StrReq(text: kind.rawValue)))
        if let res = RustBridge.decode(ExportAppRes.self, from: json) {
            return (res.label, res.href)
        }
        return ("Docs", "/apps/docs")
    }

    /// "edited since", "source deleted" or "up to date".
    public static func exportSourceNote(_ status: API.LibraryExportSource.Status) -> String {
        let json = knPanelsCall(op: "library.export_source_note", inputJson: RustBridge.encode(StrReq(text: status.rawValue)))
        return RustBridge.decode(TextRes.self, from: json)?.text ?? "up to date"
    }

    public static func isPDF(_ contentType: String?) -> Bool {
        let json = knPanelsCall(op: "library.is_pdf", inputJson: RustBridge.encode(StrReq(text: contentType ?? "")))
        return RustBridge.decode(BoolRes.self, from: json)?.result ?? false
    }

    /// Whether a Library item can be embedded inline in a Knowledge page via `![[library:...]]`.
    public static func isKnowledgeEmbeddable(_ item: API.LibraryItem) -> Bool {
        let json = knPanelsCall(
            op: "library.is_knowledge_embeddable",
            inputJson: RustBridge.encode(EmbeddableReq(kind: item.kind.rawValue, contentType: item.contentType))
        )
        return RustBridge.decode(BoolRes.self, from: json)?.result ?? false
    }

    /// Strips wikilink-breaking characters from a Library item's display name for `library:<id>/<label>`.
    public static func sanitizedEmbedLabel(_ raw: String) -> String {
        let json = knPanelsCall(op: "library.sanitized_embed_label", inputJson: RustBridge.encode(StrReq(text: raw)))
        return RustBridge.decode(TextRes.self, from: json)?.text ?? ""
    }

    /// The target inside `![[...]]` for a Library item, e.g. `library:<uuid>/Harbour map`.
    public static func embedRef(id: String, title: String? = nil, filename: String? = nil) -> String {
        let json = knPanelsCall(
            op: "library.embed_ref",
            inputJson: RustBridge.encode(EmbedRefReq(id: id, title: title, filename: filename))
        )
        return RustBridge.decode(TextRes.self, from: json)?.text ?? "library:\(id)"
    }

    public static func embedRef(for item: API.LibraryItem) -> String {
        embedRef(id: item.id, title: item.title, filename: item.filename)
    }

    /// Full Knowledge markdown embed for a Library item, e.g. `![[library:<uuid>/Harbour map]]`.
    public static func embedMarkdown(id: String, title: String? = nil, filename: String? = nil) -> String {
        let json = knPanelsCall(
            op: "library.embed_markdown",
            inputJson: RustBridge.encode(EmbedRefReq(id: id, title: title, filename: filename))
        )
        return RustBridge.decode(TextRes.self, from: json)?.text ?? "![[library:\(id)]]"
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
        let json = knPanelsCall(op: "library.item_id_from_url", inputJson: RustBridge.encode(StrReq(text: raw)))
        return RustBridge.decode(IdRes.self, from: json)?.id
    }

    /// The item's content and its download, as API paths.
    public static func contentPath(_ id: String, download: Bool = false) -> String {
        let json = knPanelsCall(
            op: "library.content_path",
            inputJson: RustBridge.encode(ContentPathReq(id: id, download: download))
        )
        return RustBridge.decode(PathRes.self, from: json)?.path ?? "/api/v1/library/\(id)/content"
    }

    public static func posterPath(_ id: String) -> String {
        let json = knPanelsCall(op: "library.poster_path", inputJson: RustBridge.encode(StrReq(text: id)))
        return RustBridge.decode(PathRes.self, from: json)?.path ?? "/api/v1/library/\(id)/poster"
    }

    // MARK: Formatting

    /// "512 B", "17 KB", "1.2 MB" (web lib/files.ts `formatBytes`).
    public static func formatBytes(_ n: Int) -> String {
        let json = knPanelsCall(op: "library.format_bytes", inputJson: RustBridge.encode(NumReq(n: n)))
        return RustBridge.decode(TextRes.self, from: json)?.text ?? "\(n) B"
    }

    /// "0:42", "12:05", "1:02:03" (web lib/chat-video.ts `clock`).
    public static func clock(_ ms: Int) -> String {
        let json = knPanelsCall(op: "library.clock", inputJson: RustBridge.encode(NumReq(n: ms)))
        return RustBridge.decode(TextRes.self, from: json)?.text ?? "0:00"
    }

    /// "MP3", "WAV": the file's extension, else its MIME subtype (web lib/chat-audio.ts `audioFormat`).
    public static func audioFormat(contentType: String, filename: String) -> String {
        let json = knPanelsCall(
            op: "library.audio_format",
            inputJson: RustBridge.encode(AudioFmtReq(contentType: contentType, filename: filename))
        )
        return RustBridge.decode(TextRes.self, from: json)?.text ?? ""
    }

    /// The bars a waveform draws, 0.08…1: the server's peaks resampled to `count`, or a flat line for a
    /// format it can't decode (web lib/chat-audio.ts `waveBars`).
    public static func waveBars(_ peaks: [Int]?, count: Int = 64) -> [Double] {
        let json = knPanelsCall(
            op: "library.wave_bars",
            inputJson: RustBridge.encode(WaveBarsReq(peaks: peaks, count: max(0, count)))
        )
        return RustBridge.decode([Double].self, from: json, fallback: Array(repeating: 0.08, count: max(0, count)))
    }

    public static let speeds: [Double] = [0.75, 1, 1.25, 1.5, 2]

    /// The next playback speed after `rate`, wrapping around.
    public static func nextSpeed(_ rate: Double) -> Double {
        let json = knPanelsCall(op: "library.next_speed", inputJson: RustBridge.encode(RateReq(rate: rate)))
        return RustBridge.decode(RateRes.self, from: json)?.rate ?? 1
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
        let json = knPanelsCall(op: "library.summary_text", inputJson: RustBridge.encode(StrReq(text: markdown)))
        return RustBridge.decode(TextRes.self, from: json)?.text ?? markdown
    }

    /// "youtube.com" from a URL, without "www." (web lib/web-search.ts `hostOf`).
    public static func host(_ url: String) -> String {
        let json = knPanelsCall(op: "library.host", inputJson: RustBridge.encode(StrReq(text: url)))
        return RustBridge.decode(HostRes.self, from: json)?.host ?? url
    }

    // MARK: Artifacts ("From spaces")

    /// "ADR-012 · Postgres partitioning" for numbered types (web `artifactTitle`).
    public static func artifactTitle(title: String, displayId: String?) -> String {
        let json = knPanelsCall(
            op: "library.artifact_title",
            inputJson: RustBridge.encode(ArtifactTitleReq(title: title, displayId: displayId))
        )
        return RustBridge.decode(TextRes.self, from: json)?.text ?? title
    }

    /// "PDF", "PNG" from a content type or filename (web lib/files.ts `fileKind`).
    public static func fileKind(contentType: String, filename: String?) -> String {
        let json = knPanelsCall(
            op: "library.file_kind",
            inputJson: RustBridge.encode(FileKindReq(contentType: contentType, filename: filename))
        )
        return RustBridge.decode(TextRes.self, from: json)?.text ?? "FILE"
    }

    /// A list row's second line: "v3 · 9 sections", "Generated · 5 sections", "PNG · 17 KB" (web `artifactMeta`).
    public static func artifactMeta(_ a: API.ArtifactSummary) -> String {
        let c = a.content
        let req = ArtifactMetaReq(
            contentKind: c.kind.rawValue,
            contentType: c.contentType,
            filename: c.filename,
            sizeBytes: c.sizeBytes,
            sections: c.sections,
            artifactType: a.type.rawValue,
            authorType: a.author.type.rawValue,
            versionLabel: a.versionLabel
        )
        let json = knPanelsCall(op: "library.artifact_meta", inputJson: RustBridge.encode(req))
        return RustBridge.decode(TextRes.self, from: json)?.text ?? ""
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
        let json = knPanelsCall(op: "library.guess_type", inputJson: RustBridge.encode(NameMimeReq(name: name, mime: mime)))
        let raw = RustBridge.decode(TypeRes.self, from: json)?.type ?? "spec"
        return API.ArtifactType(rawValue: raw) ?? .spec
    }

    public static func isSVGFile(name: String, mime: String) -> Bool {
        let json = knPanelsCall(op: "library.is_svg_file", inputJson: RustBridge.encode(NameMimeReq(name: name, mime: mime)))
        return RustBridge.decode(BoolRes.self, from: json)?.result ?? false
    }

    /// A new mockup's starting SVG: a 1280×800 wireframe titled `title` (web lib/mockup.ts `blankWireframe`).
    public static func blankWireframe(title: String) -> String {
        let json = knPanelsCall(op: "library.blank_wireframe", inputJson: RustBridge.encode(StrReq(text: title)))
        return RustBridge.decode(SvgRes.self, from: json)?.svg ?? ""
    }
}
