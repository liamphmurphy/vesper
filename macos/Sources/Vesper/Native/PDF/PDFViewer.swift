import AppKit
import PDFKit
import SwiftUI
import VesperCore

extension ReaderHighlightColor {
    var swiftUIColor: Color {
        switch self {
        case .yellow: return Color(red: 0.96, green: 0.78, blue: 0.16)
        case .green: return Color(red: 0.24, green: 0.74, blue: 0.44)
        case .blue: return Color(red: 0.24, green: 0.56, blue: 0.96)
        case .pink: return Color(red: 0.92, green: 0.36, blue: 0.62)
        case .purple: return Color(red: 0.64, green: 0.42, blue: 0.94)
        }
    }

    var nsColor: NSColor {
        switch self {
        case .yellow: return NSColor(calibratedRed: 0.98, green: 0.84, blue: 0.22, alpha: 0.38)
        case .green: return NSColor(calibratedRed: 0.28, green: 0.80, blue: 0.48, alpha: 0.36)
        case .blue: return NSColor(calibratedRed: 0.28, green: 0.62, blue: 0.98, alpha: 0.36)
        case .pink: return NSColor(calibratedRed: 0.95, green: 0.42, blue: 0.66, alpha: 0.36)
        case .purple: return NSColor(calibratedRed: 0.68, green: 0.48, blue: 0.96, alpha: 0.36)
        }
    }
}

/// One PDF in PDFKit: fetched from the API with the session, shown with page thumbnails, search,
/// text selection, persistent Deep Reader highlights & margin notes, and reading-position auto-save.
/// It's also the find bar's target where a screen hands it over (`NativeFindModel.searcher`).
@MainActor
@Observable
final class PDFViewerModel: FindTarget {
    enum Phase: Equatable { case loading, loaded, failed(String) }

    private(set) var phase: Phase = .loading
    private(set) var pageIndex = 0
    private(set) var pageCount = 0
    private(set) var matchCount = 0
    /// The current match, 0-based; nil when there's none.
    private(set) var matchIndex: Int?
    var showsThumbnails = true
    var showsNotesDrawer = false

    // Deep Reader state
    private(set) var annotations: [ReaderAnnotation] = []
    private(set) var currentSelectionText = ""
    private(set) var currentSelectionPageIndex = 0
    private(set) var savingAnnotation = false
    private(set) var restoredProgressPercent: Double?
    private(set) var sourceId = ""
    private(set) var sourceTitle = "PDF"

    @ObservationIgnored let pdfView = PDFView()
    @ObservationIgnored let thumbnails = PDFThumbnailView()
    @ObservationIgnored private var matches: [PDFSelection] = []
    @ObservationIgnored private var searched: (query: String, caseSensitive: Bool)?
    @ObservationIgnored private var loadedPath: String?
    @ObservationIgnored private var apiClient: APIClient?
    @ObservationIgnored private var appliedHighlights: [String: [(PDFPage, PDFAnnotation)]] = [:]
    @ObservationIgnored private var progressSaveTask: Task<Void, Never>?
    @ObservationIgnored private var isRestoringProgress = false

    init() {
        pdfView.autoScales = true
        pdfView.displayMode = .singlePageContinuous
        pdfView.displayDirection = .vertical
        pdfView.displaysPageBreaks = true
        thumbnails.pdfView = pdfView
        thumbnails.thumbnailSize = CGSize(width: 76, height: 98)
        thumbnails.maximumNumberOfColumns = 1
        thumbnails.backgroundColor = .clear
    }

    /// Fetches the PDF at an API path (`/api/v1/…`) and shows it. Loading the same path again is a no-op.
    func load(
        path: String,
        client: APIClient?,
        sourceId: String? = nil,
        sourceTitle: String? = nil
    ) async {
        let effectiveId = (sourceId?.trimmingCharacters(in: .whitespacesAndNewlines)).flatMap { $0.isEmpty ? nil : $0 } ?? path
        let effectiveTitle = (sourceTitle?.trimmingCharacters(in: .whitespacesAndNewlines)).flatMap { $0.isEmpty ? nil : $0 } ?? "PDF"
        guard path != loadedPath || phase != .loaded else {
            self.sourceId = effectiveId
            self.sourceTitle = effectiveTitle
            return
        }
        phase = .loading
        apiClient = client
        self.sourceId = effectiveId
        self.sourceTitle = effectiveTitle
        clearAppliedHighlights()
        annotations = []
        currentSelectionText = ""
        restoredProgressPercent = nil

        guard let client else {
            phase = .failed(APIError.unauthorized.userMessage)
            return
        }
        do {
            let data = try await client.request("GET", path, headers: ["Accept": "application/pdf"], timeout: 120)
            guard let document = PDFDocument(data: data) else {
                phase = .failed("This file isn\u{2019}t a PDF Vesper can read.")
                return
            }
            pdfView.document = document
            loadedPath = path
            pageCount = document.pageCount
            syncPage(shouldSaveProgress: false)
            clearFind()
            phase = .loaded

            await restoreProgressAndAnnotations(client: client, sourceId: effectiveId)
        } catch is CancellationError {
            return
        } catch {
            phase = .failed((error as? APIError)?.userMessage ?? error.localizedDescription)
        }
    }

    /// Follows PDFView's current page (the view calls it on `.PDFViewPageChanged`).
    func syncPage(shouldSaveProgress: Bool = true) {
        guard let document = pdfView.document, let page = pdfView.currentPage else { return }
        pageIndex = document.index(for: page)
        if shouldSaveProgress, phase == .loaded, !isRestoringProgress {
            scheduleProgressSave()
        }
    }

    /// Tracks the user's active PDF text selection (the view calls it on `.PDFViewSelectionChanged`).
    func syncSelection() {
        guard let sel = pdfView.currentSelection,
              let raw = sel.string?.trimmingCharacters(in: .whitespacesAndNewlines),
              !raw.isEmpty else {
            currentSelectionText = ""
            return
        }
        currentSelectionText = raw
        if let page = sel.pages.first, let doc = pdfView.document {
            currentSelectionPageIndex = doc.index(for: page)
        } else {
            currentSelectionPageIndex = pageIndex
        }
    }

    func go(toPage index: Int) {
        guard let page = pdfView.document?.page(at: min(max(index, 0), max(pageCount - 1, 0))) else { return }
        pdfView.go(to: page)
    }

    func jump(to annotation: ReaderAnnotation) {
        if let idx = ReaderRetentionLogic.pdfPageIndex(from: annotation.locator) {
            go(toPage: idx)
        }
    }

    func zoomIn() { pdfView.zoomIn(nil) }
    func zoomOut() { pdfView.zoomOut(nil) }
    func zoomToFit() { pdfView.autoScales = true }

    // MARK: Deep Reader Progress & Annotations

    private func restoreProgressAndAnnotations(client: APIClient, sourceId: String) async {
        async let progressResult: ReaderProgress? = try? await client.send(
            ReaderRetentionAPI.getProgress(sourceKind: "pdf", sourceId: sourceId)
        )
        async let annotationsResult: ReaderAnnotationListResponse? = try? await client.send(
            ReaderRetentionAPI.listAnnotations(sourceKind: "pdf", sourceId: sourceId, limit: 200)
        )

        let (progress, annList) = await (progressResult, annotationsResult)

        if let progress, phase == .loaded, self.sourceId == sourceId {
            isRestoringProgress = true
            defer { isRestoringProgress = false }
            if let savedZoom = Self.doubleValue(progress.position["zoom"]), savedZoom > 0.2, savedZoom < 6.0 {
                pdfView.autoScales = false
                pdfView.scaleFactor = CGFloat(savedZoom)
            }
            if let savedPage = ReaderRetentionLogic.pdfPageIndex(from: progress.position),
               savedPage > 0, savedPage < pageCount {
                go(toPage: savedPage)
                pageIndex = savedPage
            }
            if progress.percent > 0 {
                restoredProgressPercent = progress.percent
            }
        }

        if let items = annList?.annotations, phase == .loaded, self.sourceId == sourceId {
            annotations = Self.sortedAnnotations(items)
            reapplyAllHighlights()
        }
    }

    private func scheduleProgressSave() {
        guard let client = apiClient, !sourceId.isEmpty, pageCount > 0 else { return }
        let sid = sourceId
        let currentPage = pageIndex
        let total = pageCount
        let zoom = Double(pdfView.scaleFactor)
        let pct = total <= 1 ? 100.0 : min(100.0, max(0.0, (Double(currentPage + 1) / Double(total)) * 100.0))

        progressSaveTask?.cancel()
        progressSaveTask = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(700))
            guard !Task.isCancelled else { return }
            let body = UpsertReaderProgressBody(
                sourceKind: "pdf",
                sourceId: sid,
                position: [
                    "page_index": .int(currentPage),
                    "total_pages": .int(total),
                    "zoom": .double(zoom),
                ],
                percent: pct
            )
            _ = try? await client.send(ReaderRetentionAPI.upsertProgress(body))
            await MainActor.run {
                self?.restoredProgressPercent = pct
            }
        }
    }

    @discardableResult
    func createHighlightFromSelection(
        color: ReaderHighlightColor,
        note: String = ""
    ) async -> Result<ReaderAnnotation, Error> {
        guard let client = apiClient else {
            return .failure(APIError.unauthorized)
        }
        let quote = currentSelectionText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !quote.isEmpty else {
            return .failure(APIError.decoding("No text selected."))
        }
        savingAnnotation = true
        defer { savingAnnotation = false }

        let (pageIdx, rects) = captureCurrentSelectionLocator()
        let locator = ReaderRetentionLogic.pdfLocator(pageIndex: pageIdx, rects: rects)
        let body = CreateReaderAnnotationBody(
            sourceKind: "pdf",
            sourceId: sourceId,
            sourceTitle: sourceTitle,
            sourceUrl: loadedPath ?? "",
            quote: quote,
            note: note.trimmingCharacters(in: .whitespacesAndNewlines),
            color: color,
            locator: locator
        )
        do {
            let created = try await client.send(ReaderRetentionAPI.createAnnotation(body))
            annotations = Self.sortedAnnotations(annotations + [created])
            applyHighlight(for: created)
            pdfView.clearSelection()
            currentSelectionText = ""
            return .success(created)
        } catch {
            return .failure(error)
        }
    }

    func updateAnnotation(
        id: String,
        note: String? = nil,
        color: ReaderHighlightColor? = nil
    ) async -> Result<ReaderAnnotation, Error> {
        guard let client = apiClient else { return .failure(APIError.unauthorized) }
        do {
            let updated = try await client.send(
                ReaderRetentionAPI.updateAnnotation(
                    id: id,
                    UpdateReaderAnnotationBody(note: note, color: color?.rawValue)
                )
            )
            if let idx = annotations.firstIndex(where: { $0.id == id }) {
                annotations[idx] = updated
            }
            removeHighlight(for: id)
            applyHighlight(for: updated)
            return .success(updated)
        } catch {
            return .failure(error)
        }
    }

    func deleteAnnotation(id: String) async -> Result<Void, Error> {
        guard let client = apiClient else { return .failure(APIError.unauthorized) }
        do {
            _ = try await client.send(ReaderRetentionAPI.deleteAnnotation(id: id))
            annotations.removeAll { $0.id == id }
            removeHighlight(for: id)
            return .success(())
        } catch {
            return .failure(error)
        }
    }

    func createFlashcard(from annotation: ReaderAnnotation) async -> Result<RetentionCard, Error> {
        guard let client = apiClient else { return .failure(APIError.unauthorized) }
        do {
            let card = try await client.send(
                ReaderRetentionAPI.createCardFromAnnotation(
                    annotationId: annotation.id,
                    deck: sourceTitle
                )
            )
            return .success(card)
        } catch {
            return .failure(error)
        }
    }

    private func captureCurrentSelectionLocator() -> (Int, [[Double]]) {
        guard let document = pdfView.document, let sel = pdfView.currentSelection else {
            return (currentSelectionPageIndex, [])
        }
        guard let targetPage = sel.pages.first else {
            return (currentSelectionPageIndex, [])
        }
        let pageIdx = document.index(for: targetPage)
        let lines = sel.selectionsByLine()
        var rects: [[Double]] = []
        for line in lines {
            if line.pages.contains(targetPage) {
                let bounds = line.bounds(for: targetPage)
                if !bounds.isEmpty && bounds.width > 0 && bounds.height > 0 {
                    rects.append([
                        Double(bounds.origin.x),
                        Double(bounds.origin.y),
                        Double(bounds.size.width),
                        Double(bounds.size.height),
                    ])
                }
            }
        }
        if rects.isEmpty {
            let bounds = sel.bounds(for: targetPage)
            if !bounds.isEmpty && bounds.width > 0 && bounds.height > 0 {
                rects.append([
                    Double(bounds.origin.x),
                    Double(bounds.origin.y),
                    Double(bounds.size.width),
                    Double(bounds.size.height),
                ])
            }
        }
        return (pageIdx, rects)
    }

    private func clearAppliedHighlights() {
        for pairs in appliedHighlights.values {
            for (page, ann) in pairs {
                page.removeAnnotation(ann)
            }
        }
        appliedHighlights.removeAll()
    }

    private func removeHighlight(for annotationId: String) {
        guard let pairs = appliedHighlights.removeValue(forKey: annotationId) else { return }
        for (page, ann) in pairs {
            page.removeAnnotation(ann)
        }
    }

    private func reapplyAllHighlights() {
        clearAppliedHighlights()
        for ann in annotations {
            applyHighlight(for: ann)
        }
    }

    private func applyHighlight(for annotation: ReaderAnnotation) {
        guard let document = pdfView.document else { return }
        removeHighlight(for: annotation.id)

        let nsColor = annotation.highlightColor.nsColor
        var added: [(PDFPage, PDFAnnotation)] = []

        if let pageIdx = ReaderRetentionLogic.pdfPageIndex(from: annotation.locator),
           let page = document.page(at: pageIdx) {
            let rects = ReaderRetentionLogic.pdfRects(from: annotation.locator)
            if !rects.isEmpty {
                for r in rects {
                    let cgRect = CGRect(x: r[0], y: r[1], width: r[2], height: r[3])
                    let pdfAnn = PDFAnnotation(bounds: cgRect, forType: .highlight, withProperties: nil)
                    pdfAnn.color = nsColor
                    page.addAnnotation(pdfAnn)
                    added.append((page, pdfAnn))
                }
            }
        }

        // Fallback: search the quote on the target page (or document) if saved rects were unavailable.
        if added.isEmpty, !annotation.quote.isEmpty {
            let searchSnippet = String(annotation.quote.prefix(160))
            let found = document.findString(searchSnippet, withOptions: [.caseInsensitive])
            let targetPageIdx = ReaderRetentionLogic.pdfPageIndex(from: annotation.locator)
            let chosen = found.first(where: { sel in
                guard let targetPageIdx, let p = sel.pages.first else { return true }
                return document.index(for: p) == targetPageIdx
            }) ?? found.first

            if let chosen {
                for line in chosen.selectionsByLine() {
                    for page in line.pages {
                        let bounds = line.bounds(for: page)
                        guard !bounds.isEmpty else { continue }
                        let pdfAnn = PDFAnnotation(bounds: bounds, forType: .highlight, withProperties: nil)
                        pdfAnn.color = nsColor
                        page.addAnnotation(pdfAnn)
                        added.append((page, pdfAnn))
                    }
                }
            }
        }

        if !added.isEmpty {
            appliedHighlights[annotation.id] = added
        }
    }

    private static func sortedAnnotations(_ list: [ReaderAnnotation]) -> [ReaderAnnotation] {
        list.sorted { a, b in
            let pa = ReaderRetentionLogic.pdfPageIndex(from: a.locator) ?? Int.max
            let pb = ReaderRetentionLogic.pdfPageIndex(from: b.locator) ?? Int.max
            if pa != pb { return pa < pb }
            return a.createdAt < b.createdAt
        }
    }

    private static func doubleValue(_ value: JSONValue?) -> Double? {
        guard let value else { return nil }
        switch value {
        case .double(let d) where d.isFinite: return d
        case .int(let i): return Double(i)
        default: return nil
        }
    }

    // MARK: Search

    func find(_ query: String, backwards: Bool, caseSensitive: Bool) async -> Bool {
        search(query, backwards: backwards, caseSensitive: caseSensitive)
    }

    /// Moves to the next (or previous) match, marking every match; a new query starts from the top.
    @discardableResult
    func search(_ query: String, backwards: Bool = false, caseSensitive: Bool = false) -> Bool {
        guard let document = pdfView.document, FindLogic.shouldSearch(query: query) else {
            clearFind()
            return false
        }
        if searched?.query != query || searched?.caseSensitive != caseSensitive {
            let options: NSString.CompareOptions = caseSensitive ? [] : [.caseInsensitive, .diacriticInsensitive]
            matches = document.findString(query, withOptions: options)
            for match in matches { match.color = NSColor.findHighlightColor.withAlphaComponent(0.45) }
            pdfView.highlightedSelections = matches
            searched = (query, caseSensitive)
            matchCount = matches.count
            matchIndex = nil
        }
        guard !matches.isEmpty else {
            matchIndex = nil
            return false
        }
        let next = matchIndex.map { (backwards ? $0 - 1 + matches.count : $0 + 1) % matches.count } ?? (backwards ? matches.count - 1 : 0)
        matchIndex = next
        pdfView.setCurrentSelection(matches[next], animate: true)
        pdfView.go(to: matches[next])
        return true
    }

    func clearFind() {
        matches = []
        searched = nil
        matchCount = 0
        matchIndex = nil
        pdfView.highlightedSelections = nil
        pdfView.clearSelection()
    }
}

/// The viewer: header with thumbnails, page, zoom, Notes drawer toggle & search;
/// floating selection action bar when text is highlighted; thumbnails + PDF + collapsible margin drawer.
struct PDFViewerView: View {
    @Environment(NativeScreenContext.self) private var context: NativeScreenContext?
    @Environment(\.vesperTheme) private var theme
    let model: PDFViewerModel
    /// Retries a failed load.
    var retry: () -> Void = {}

    @State private var query = ""
    @State private var notePopoverOpen = false
    @State private var noteDraft = ""
    @State private var noteColor: ReaderHighlightColor = .yellow
    @State private var editingAnnotationId: String?
    @State private var editingNoteText = ""
    @FocusState private var searchFocused: Bool

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider().overlay(theme.palette.border)
            if model.phase == .loaded, !model.currentSelectionText.isEmpty {
                selectionActionBar
                Divider().overlay(theme.palette.border)
            }
            ZStack {
                HStack(spacing: 0) {
                    if model.showsThumbnails {
                        PDFKitHost(view: model.thumbnails)
                            .frame(width: 104)
                            .background(theme.swiftUIColor("surface-sunken", fallback: theme.palette.surface))
                        Divider().overlay(theme.palette.border)
                    }
                    PDFKitHost(view: model.pdfView)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                    if model.showsNotesDrawer {
                        Divider().overlay(theme.palette.border)
                        notesDrawer
                            .frame(width: 280)
                    }
                }
                .opacity(model.phase == .loaded ? 1 : 0)
                switch model.phase {
                case .loading:
                    ProgressView().controlSize(.small)
                case .failed(let message):
                    QueryErrorView(message: "Couldn\u{2019}t open the PDF: \(message)", retry: retry)
                        .frame(maxWidth: 520)
                case .loaded:
                    EmptyView()
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(theme.swiftUIColor("surface-sunken", fallback: theme.palette.surface))
        .onReceive(NotificationCenter.default.publisher(for: .PDFViewPageChanged, object: model.pdfView)) { _ in
            model.syncPage()
        }
        .onReceive(NotificationCenter.default.publisher(for: .PDFViewSelectionChanged, object: model.pdfView)) { _ in
            model.syncSelection()
        }
        .clipShape(RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
    }

    private var header: some View {
        HStack(spacing: 10) {
            Button { model.showsThumbnails.toggle() } label: { Image(systemName: "sidebar.left") }
                .help(model.showsThumbnails ? "Hide thumbnails" : "Show thumbnails")
                .accessibilityLabel(model.showsThumbnails ? "Hide thumbnails" : "Show thumbnails")
            Text(model.pageCount > 0 ? "Page \(model.pageIndex + 1) of \(model.pageCount)" : "")
                .monospacedDigit()
                .foregroundStyle(theme.palette.secondaryText)
            if let pct = model.restoredProgressPercent, pct > 0 {
                Text("\(Int(pct.rounded()))%")
                    .monospacedDigit()
                    .foregroundStyle(theme.palette.tertiaryText)
            }
            Spacer()
            Button { model.zoomOut() } label: { Image(systemName: "minus.magnifyingglass") }.help("Zoom out")
            Button("Fit") { model.zoomToFit() }.help("Fit to width")
            Button { model.zoomIn() } label: { Image(systemName: "plus.magnifyingglass") }.help("Zoom in")
            Button {
                withAnimation(.easeOut(duration: 0.16)) {
                    model.showsNotesDrawer.toggle()
                }
            } label: {
                HStack(spacing: 4) {
                    Image(systemName: "highlighter")
                    Text("Notes (\(model.annotations.count))")
                        .monospacedDigit()
                }
                .foregroundStyle(model.showsNotesDrawer ? theme.palette.accent : theme.palette.secondaryText)
            }
            .help("Toggle highlights & margin notes")
            searchField
        }
        .buttonStyle(.borderless)
        .vesperText(.small, theme)
        .padding(.horizontal, 10)
        .frame(height: 34)
        .disabled(model.phase != .loaded)
    }

    private var selectionActionBar: some View {
        HStack(spacing: 10) {
            HStack(spacing: 6) {
                ForEach(ReaderHighlightColor.allCases, id: \.self) { color in
                    Button {
                        saveQuickHighlight(color: color)
                    } label: {
                        Circle()
                            .fill(color.swiftUIColor)
                            .frame(width: 14, height: 14)
                            .overlay(Circle().stroke(Color.black.opacity(0.18), lineWidth: 0.75))
                    }
                    .buttonStyle(.plain)
                    .help("Highlight \(color.label)")
                    .accessibilityLabel("Highlight \(color.label)")
                }
            }

            Divider().frame(height: 14)

            Button {
                noteDraft = ""
                noteColor = .yellow
                notePopoverOpen = true
            } label: {
                Label("Margin Note", systemImage: "plus.bubble")
            }
            .buttonStyle(.borderless)
            .popover(isPresented: $notePopoverOpen, arrowEdge: .bottom) {
                marginNotePopover
            }

            Button {
                makeFlashcardFromSelection()
            } label: {
                Label("Make Flashcard", systemImage: "rectangle.on.rectangle.angled")
            }
            .buttonStyle(.borderless)

            Button {
                askPersona(quote: model.currentSelectionText, note: nil)
            } label: {
                Label("Ask Persona", systemImage: "sparkles")
            }
            .buttonStyle(.borderless)

            Spacer()

            Text(model.currentSelectionText)
                .lineLimit(1)
                .truncationMode(.tail)
                .foregroundStyle(theme.palette.tertiaryText)
                .frame(maxWidth: 220, alignment: .trailing)
        }
        .vesperText(.small, theme)
        .padding(.horizontal, 12)
        .frame(height: 34)
        .background(theme.palette.surface)
        .disabled(model.savingAnnotation)
    }

    private var marginNotePopover: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Add Margin Note")
                .font(.system(size: theme.pointSize(.body), weight: .semibold))
            Text("\u{201C}\(model.currentSelectionText)\u{201D}")
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.secondaryText)
                .lineLimit(3)
            HStack(spacing: 8) {
                ForEach(ReaderHighlightColor.allCases, id: \.self) { color in
                    Button {
                        noteColor = color
                    } label: {
                        Circle()
                            .fill(color.swiftUIColor)
                            .frame(width: 16, height: 16)
                            .overlay(
                                Circle()
                                    .stroke(noteColor == color ? theme.palette.text : Color.clear, lineWidth: 2)
                            )
                    }
                    .buttonStyle(.plain)
                }
            }
            TextEditor(text: $noteDraft)
                .font(.system(size: theme.pointSize(.body)))
                .frame(height: 76)
                .scrollContentBackground(.hidden)
                .padding(6)
                .background(theme.swiftUIColor("surface-sunken", fallback: theme.palette.surface), in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
            HStack {
                Spacer()
                Button("Cancel") { notePopoverOpen = false }
                    .buttonStyle(.vesper())
                Button("Save Note") {
                    let text = noteDraft
                    let color = noteColor
                    notePopoverOpen = false
                    saveQuickHighlight(color: color, note: text)
                }
                .buttonStyle(.vesper(.primary))
            }
        }
        .padding(12)
        .frame(width: 300)
        .background(theme.palette.surface)
    }

    private var notesDrawer: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text("Highlights & Notes")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                Spacer()
                Text("\(model.annotations.count)")
                    .vesperText(.small, theme)
                    .monospacedDigit()
                    .foregroundStyle(theme.palette.tertiaryText)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
            Divider().overlay(theme.palette.border)

            if model.annotations.isEmpty {
                VStack(spacing: 8) {
                    Image(systemName: "highlighter")
                        .font(.system(size: 20))
                        .foregroundStyle(theme.palette.tertiaryText)
                    Text("No highlights yet")
                        .font(.system(size: theme.pointSize(.body), weight: .medium))
                    Text("Select text in the PDF to highlight, add margin notes, or create flashcards.")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                        .multilineTextAlignment(.center)
                }
                .padding(20)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 10) {
                        ForEach(model.annotations) { ann in
                            annotationRow(ann)
                        }
                    }
                    .padding(10)
                }
            }
        }
        .background(theme.palette.surface)
    }

    private func annotationRow(_ ann: ReaderAnnotation) -> some View {
        let pageLabel: String = {
            if let idx = ReaderRetentionLogic.pdfPageIndex(from: ann.locator) {
                return "Page \(idx + 1)"
            }
            return "Note"
        }()

        return HStack(alignment: .top, spacing: 8) {
            RoundedRectangle(cornerRadius: 2)
                .fill(ann.highlightColor.swiftUIColor)
                .frame(width: 4)

            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 6) {
                    Button {
                        model.jump(to: ann)
                    } label: {
                        Text(pageLabel)
                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                            .foregroundStyle(theme.palette.accent)
                    }
                    .buttonStyle(.plain)
                    Spacer()
                    Button {
                        createFlashcard(for: ann)
                    } label: {
                        Text("\u{2192} Flashcard")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                    }
                    .buttonStyle(.plain)
                    .help("Create FSRS-5 flashcard from highlight")

                    Button {
                        askPersona(quote: ann.quote, note: ann.note)
                    } label: {
                        Image(systemName: "sparkles")
                            .font(.system(size: 11))
                            .foregroundStyle(theme.palette.secondaryText)
                    }
                    .buttonStyle(.plain)
                    .help("Ask Persona")

                    Button {
                        deleteAnnotation(ann)
                    } label: {
                        Image(systemName: "trash")
                            .font(.system(size: 11))
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                    .buttonStyle(.plain)
                    .help("Delete highlight")
                }

                if !ann.quote.isEmpty {
                    Text("\u{201C}\(ann.quote)\u{201D}")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.text)
                        .lineLimit(4)
                        .onTapGesture { model.jump(to: ann) }
                }

                if editingAnnotationId == ann.id {
                    VStack(alignment: .leading, spacing: 6) {
                        TextField("Margin note", text: $editingNoteText, axis: .vertical)
                            .textFieldStyle(.roundedBorder)
                            .vesperText(.small, theme)
                        HStack(spacing: 6) {
                            Spacer()
                            Button("Cancel") { editingAnnotationId = nil }
                                .buttonStyle(.borderless)
                            Button("Save") {
                                let nextNote = editingNoteText
                                editingAnnotationId = nil
                                Task {
                                    let res = await model.updateAnnotation(id: ann.id, note: nextNote)
                                    if case .failure(let err) = res {
                                        showToast(id: "pdf.note.err.\(ann.id)", title: "Couldn\u{2019}t update note", description: (err as? APIError)?.userMessage, tone: .error)
                                    }
                                }
                            }
                            .buttonStyle(.borderless)
                            .foregroundStyle(theme.palette.accent)
                        }
                        .vesperText(.small, theme)
                    }
                } else {
                    if !ann.note.isEmpty {
                        Text(ann.note)
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                            .onTapGesture {
                                editingAnnotationId = ann.id
                                editingNoteText = ann.note
                            }
                    } else {
                        Button("Add note\u{2026}") {
                            editingAnnotationId = ann.id
                            editingNoteText = ""
                        }
                        .buttonStyle(.plain)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.tertiaryText)
                    }
                }
            }
        }
        .padding(8)
        .background(theme.swiftUIColor("surface-sunken", fallback: theme.palette.surface), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
    }

    private var searchField: some View {
        HStack(spacing: 4) {
            Image(systemName: "magnifyingglass").foregroundStyle(theme.palette.tertiaryText)
            TextField("Search", text: $query)
                .textFieldStyle(.plain)
                .frame(width: 140)
                .focused($searchFocused)
                .onSubmit { model.search(query, backwards: NSEvent.modifierFlags.contains(.shift)) }
                .onChange(of: query) { _, text in model.search(text) }
                .onExitCommand { query = "" }
            if !query.isEmpty {
                Text(model.matchCount == 0 ? "No matches" : "\((model.matchIndex ?? 0) + 1) of \(model.matchCount)")
                    .monospacedDigit()
                    .foregroundStyle(theme.palette.tertiaryText)
                Button { model.search(query, backwards: true) } label: { Image(systemName: "chevron.up") }.help("Previous match")
                Button { model.search(query) } label: { Image(systemName: "chevron.down") }.help("Next match")
            }
        }
        .padding(.horizontal, 6)
        .frame(height: 24)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).stroke(searchFocused ? theme.palette.accent : theme.palette.border))
    }

    // MARK: Actions

    private func saveQuickHighlight(color: ReaderHighlightColor, note: String = "") {
        Task {
            let res = await model.createHighlightFromSelection(color: color, note: note)
            switch res {
            case .success:
                if !note.isEmpty {
                    model.showsNotesDrawer = true
                }
                showToast(id: "pdf.highlight.ok", title: note.isEmpty ? "Highlight saved" : "Margin note saved", tone: .success)
            case .failure(let err):
                showToast(id: "pdf.highlight.err", title: "Couldn\u{2019}t save highlight", description: (err as? APIError)?.userMessage, tone: .error)
            }
        }
    }

    private func makeFlashcardFromSelection() {
        Task {
            let annRes = await model.createHighlightFromSelection(color: .yellow)
            switch annRes {
            case .success(let ann):
                let cardRes = await model.createFlashcard(from: ann)
                switch cardRes {
                case .success(let card):
                    showToast(id: "pdf.card.ok.\(card.id)", title: "Added to FSRS-5 flashcards", description: "Deck: \(card.deck)", tone: .success)
                case .failure(let err):
                    showToast(id: "pdf.card.err", title: "Highlight saved, flashcard failed", description: (err as? APIError)?.userMessage, tone: .error)
                }
            case .failure(let err):
                showToast(id: "pdf.card.ann.err", title: "Couldn\u{2019}t create flashcard", description: (err as? APIError)?.userMessage, tone: .error)
            }
        }
    }

    private func createFlashcard(for ann: ReaderAnnotation) {
        Task {
            let res = await model.createFlashcard(from: ann)
            switch res {
            case .success(let card):
                showToast(id: "pdf.card.ok.\(card.id)", title: "Added to FSRS-5 flashcards", description: "Deck: \(card.deck)", tone: .success)
            case .failure(let err):
                showToast(id: "pdf.card.err.\(ann.id)", title: "Couldn\u{2019}t create flashcard", description: (err as? APIError)?.userMessage, tone: .error)
            }
        }
    }

    private func deleteAnnotation(_ ann: ReaderAnnotation) {
        Task {
            let res = await model.deleteAnnotation(id: ann.id)
            if case .failure(let err) = res {
                showToast(id: "pdf.del.err.\(ann.id)", title: "Couldn\u{2019}t delete highlight", description: (err as? APIError)?.userMessage, tone: .error)
            }
        }
    }

    private func askPersona(quote: String, note: String?) {
        let prompt = ReaderRetentionLogic.askPersonaPrompt(sourceTitle: model.sourceTitle, quote: quote, note: note)
        if let context {
            context.copyToClipboard(prompt)
            if let win = context.window() {
                win.openCompanionChat(win.companionChatId)
                showToast(id: "pdf.ask.persona", title: "Prompt copied for Companion Chat", description: "Paste into chat to discuss this passage.", tone: .success)
            } else {
                showToast(id: "pdf.ask.persona", title: "Prompt copied to clipboard", description: "Paste into any persona chat.", tone: .success)
            }
        } else {
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(prompt, forType: .string)
        }
    }

    private func showToast(id: String, title: String, description: String? = nil, tone: ToastTone = .neutral) {
        context?.showToast(ToastItemModel(id: id, title: title, description: description, tone: tone))
    }
}

/// Puts one of the model's PDFKit views in SwiftUI. The model owns it, so it survives re-renders.
private struct PDFKitHost: NSViewRepresentable {
    let view: NSView
    func makeNSView(context: Context) -> NSView { view }
    func updateNSView(_ nsView: NSView, context: Context) {}
}

/// /pdf?src=/api/v1/…&title=…: a PDF on its own, for paths that open one outside the Library (the
/// web Knowledge page's PDF embeds, in the Mac app). The find bar searches the document.
struct PDFScreen: View {
    @Environment(NativeScreenContext.self) private var context
    @State private var model = PDFViewerModel()

    private var source: String? {
        guard let src = context.match.query["src"], src.hasPrefix("/api/v1/"), !src.contains("..") else { return nil }
        return src
    }

    private var title: String {
        let raw = context.match.query["title"]?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return raw.isEmpty ? "PDF" : raw
    }

    var body: some View {
        Group {
            if let source {
                PDFViewerView(model: model) {
                    Task { await model.load(path: source, client: context.store.client, sourceTitle: title) }
                }
                .padding(12)
                .task(id: source) {
                    await model.load(path: source, client: context.store.client, sourceTitle: title)
                }
            } else {
                QueryErrorView(message: "This link doesn\u{2019}t name a PDF in Vesper.") { context.navigate("/knowledge") }
            }
        }
        .onChange(of: context.match, initial: true) { _, _ in publishChrome() }
        .onAppear {
            context.find.searcher = model
            context.onCommand = { command in
                guard case .toolbarAction(itemId: "pdf.download", _) = command, let source else { return }
                LibraryFiles.saveCopy(path: source, filename: LibraryFiles.pdfFilename(title), client: context.store.client, context: context)
            }
        }
        .onDisappear { if context.find.searcher === model { context.find.searcher = nil } }
    }

    private func publishChrome() {
        context.chrome = NativeChrome(title: title, toolbarItems: source == nil ? [] : [
            ShellToolbarItem(id: "pdf.download", label: "Download", icon: "download", kind: .button, showsLabel: true),
        ])
    }
}
