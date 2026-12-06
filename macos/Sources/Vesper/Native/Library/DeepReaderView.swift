import AppKit
import SwiftUI
import VesperCore

struct DeepReaderTarget: Identifiable, Equatable {
    let item: API.LibraryItem
    var id: String { item.id }
}

/// Distraction-free Offline Web Article Reader & Time-Synced YouTube Transcript Reader,
/// backed by `/api/v1/reader/{article,transcript,annotations,progress}` and FSRS-5 flashcards.
struct DeepReaderSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let item: API.LibraryItem
    var onToggleDone: ((API.LibraryLinkStatus) -> Void)? = nil

    @State private var loading = true
    @State private var errorMessage: String?
    @State private var article: ReaderArticleView?
    @State private var transcript: ReaderTranscriptView?
    @State private var annotations: [ReaderAnnotation] = []
    @State private var progressPercent: Double = 0
    @State private var isDone: Bool = false

    @State private var showsNotesPanel = true
    @State private var fontScale: CGFloat = 1.0
    @State private var useSerif = false

    // Article highlight composer
    @State private var quoteDraft = ""
    @State private var noteDraft = ""
    @State private var colorDraft: ReaderHighlightColor = .yellow
    @State private var savingHighlight = false

    // Video transcript state
    @State private var transcriptQuery = ""
    @State private var activeTimestamp: Double = 0
    @State private var hoveredCueIndex: Int?
    @State private var selectedCueIndex: Int?

    private var isVideo: Bool {
        item.videoId != nil
    }

    private var sourceKind: String {
        isVideo ? "video" : "web"
    }

    private var sourceURL: String {
        item.url ?? article?.url ?? transcript?.url ?? ""
    }

    private var displayTitle: String {
        if let t = article?.title, !t.isEmpty { return t }
        if let t = transcript?.title, !t.isEmpty { return t }
        return item.title
    }

    var body: some View {
        VStack(spacing: 0) {
            topBar
            Divider().overlay(theme.palette.border)

            if loading {
                VStack(spacing: 10) {
                    ProgressView().controlSize(.regular)
                    Text(isVideo ? "Loading timed transcript\u{2026}" : "Preparing clean article view\u{2026}")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if let errorMessage {
                VStack(spacing: 12) {
                    QueryErrorView(message: errorMessage) {
                        Task { await loadContent() }
                    }
                    if !sourceURL.isEmpty {
                        Button("Open Original Link") { context.openExternal(sourceURL) }
                            .buttonStyle(.vesper())
                    }
                }
                .padding(24)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                HStack(spacing: 0) {
                    Group {
                        if isVideo, let transcript {
                            videoTranscriptPane(transcript)
                        } else if let article {
                            articleReaderPane(article)
                        }
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)

                    if showsNotesPanel {
                        Divider().overlay(theme.palette.border)
                        notesMarginPanel
                            .frame(width: 310)
                            .frame(maxHeight: .infinity)
                    }
                }
            }
        }
        .background(theme.palette.background)
        .frame(minWidth: 880, idealWidth: 1060, minHeight: 620, idealHeight: 740)
        .task(id: item.id) {
            isDone = LibraryLogic.isDone(item)
            await loadContent()
        }
        .onDisappear {
            saveProgressSnapshot()
        }
    }

    // MARK: Top Bar

    private var topBar: some View {
        HStack(spacing: 10) {
            Image(systemName: isVideo ? "play.rectangle.fill" : "doc.richtext")
                .foregroundStyle(theme.palette.accent)

            VStack(alignment: .leading, spacing: 2) {
                Text(displayTitle)
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .lineLimit(1)
                HStack(spacing: 8) {
                    if let site = article?.site ?? item.site, !site.isEmpty {
                        Text(site)
                    } else if let channel = transcript?.channel, !channel.isEmpty {
                        Text(channel)
                    } else if !sourceURL.isEmpty {
                        Text(LibraryLogic.host(sourceURL))
                    }
                    if let article, article.wordCount > 0 {
                        Text("\(article.wordCount) words \u{00B7} \(max(1, article.readingMinutes)) min read")
                            .monospacedDigit()
                    }
                    if let transcript, transcript.lengthSeconds > 0 {
                        Text(ReaderRetentionLogic.formatTimestamp(Double(transcript.lengthSeconds)))
                            .monospacedDigit()
                    }
                    if article?.offlineFallback == true {
                        Text("Offline fallback")
                            .padding(.horizontal, 6)
                            .padding(.vertical, 1)
                            .background(theme.swiftUIColor("pill-human-bg", fallback: theme.palette.hover), in: Capsule())
                            .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                    }
                }
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.tertiaryText)
            }

            Spacer(minLength: 8)

            if !isVideo {
                HStack(spacing: 4) {
                    Button("A-") { fontScale = max(0.85, fontScale - 0.1) }
                        .help("Decrease text size")
                    Button("A+") { fontScale = min(1.45, fontScale + 0.1) }
                        .help("Increase text size")
                    Button(useSerif ? "Sans" : "Serif") { useSerif.toggle() }
                        .help("Toggle serif / sans-serif")
                }
                .buttonStyle(.vesper())
            }

            Button(isDone ? "Done" : "Mark Done") {
                toggleDoneStatus()
            }
            .buttonStyle(.vesper(isDone ? .primary : .outline))

            Button {
                withAnimation(.easeOut(duration: 0.16)) {
                    showsNotesPanel.toggle()
                }
            } label: {
                Label("Notes (\(annotations.count))", systemImage: "highlighter")
            }
            .buttonStyle(.vesper())

            if !sourceURL.isEmpty {
                Button {
                    if isVideo, let transcript {
                        let url = ReaderRetentionLogic.youtubeTimestampURL(
                            baseURL: transcript.url,
                            videoId: transcript.videoId,
                            startSeconds: activeTimestamp
                        )
                        context.openExternal(url)
                    } else {
                        context.openExternal(sourceURL)
                    }
                } label: {
                    Label(isVideo ? "YouTube" : "Original", systemImage: "arrow.up.right.square")
                }
                .buttonStyle(.vesper())
            }

            Button("Close") { dismiss() }
                .buttonStyle(.vesper())
                .keyboardShortcut(.cancelAction)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
        .background(theme.swiftUIColor("surface-sunken", fallback: theme.palette.surface))
    }

    // MARK: Article Reader Pane

    private func articleReaderPane(_ article: ReaderArticleView) -> some View {
        VStack(spacing: 0) {
            // Subtle progress strip
            GeometryReader { geo in
                ZStack(alignment: .leading) {
                    Rectangle().fill(theme.palette.border.opacity(0.4))
                    Rectangle()
                        .fill(theme.palette.accent)
                        .frame(width: geo.size.width * CGFloat(max(0, min(1, progressPercent / 100.0))))
                }
            }
            .frame(height: 2)

            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    Text(article.title.isEmpty ? item.title : article.title)
                        .font(.system(size: theme.pointSize(.display) * fontScale, weight: .bold, design: useSerif ? .serif : .default))
                        .textSelection(.enabled)

                    HStack(spacing: 10) {
                        if let site = article.site, !site.isEmpty {
                            Text(site).foregroundStyle(theme.palette.secondaryText)
                        }
                        if article.wordCount > 0 {
                            Text("\(article.wordCount) words \u{00B7} \(max(1, article.readingMinutes)) min read")
                                .foregroundStyle(theme.palette.tertiaryText)
                        }
                        if article.cached {
                            Text("Cached")
                                .padding(.horizontal, 6)
                                .padding(.vertical, 2)
                                .background(theme.palette.surface, in: Capsule())
                                .foregroundStyle(theme.palette.tertiaryText)
                        }
                    }
                    .vesperText(.small, theme)

                    Divider().overlay(theme.palette.border)

                    if fontScale == 1.0 && !useSerif {
                        MarkdownView(markdown: article.markdown, textStyle: .reading)
                    } else {
                        scaledArticleBody(article.markdown)
                    }

                    Divider().overlay(theme.palette.border).padding(.top, 12)

                    HStack(spacing: 10) {
                        Text("Reading progress: \(Int(progressPercent.rounded()))%")
                            .vesperText(.small, theme)
                            .monospacedDigit()
                            .foregroundStyle(theme.palette.secondaryText)
                        Spacer()
                        ForEach([25, 50, 75, 100], id: \.self) { step in
                            Button("\(step)%") {
                                progressPercent = Double(step)
                                saveProgressSnapshot()
                            }
                            .buttonStyle(.vesper(Int(progressPercent.rounded()) >= step ? .primary : .outline))
                        }
                    }
                }
                .padding(.horizontal, 36)
                .padding(.vertical, 28)
                .frame(maxWidth: 740, alignment: .leading)
                .frame(maxWidth: .infinity, alignment: .center)
            }
        }
    }

    private func scaledArticleBody(_ markdown: String) -> some View {
        let paragraphs = markdown
            .components(separatedBy: "\n\n")
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        let baseSize = theme.pointSize(.reading) * fontScale
        let design: Font.Design = useSerif ? .serif : .default

        return VStack(alignment: .leading, spacing: 14) {
            ForEach(Array(paragraphs.enumerated()), id: \.offset) { _, block in
                let attr = (try? AttributedString(
                    markdown: block,
                    options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace)
                )) ?? AttributedString(block)
                Text(attr)
                    .font(.system(size: baseSize, design: design))
                    .lineSpacing(6)
                    .foregroundStyle(theme.palette.text)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }

    // MARK: Time-Synced Video Transcript Pane

    private func videoTranscriptPane(_ transcript: ReaderTranscriptView) -> some View {
        let filtered = ReaderRetentionLogic.filterTranscriptLines(transcript.lines, query: transcriptQuery)

        return VStack(spacing: 0) {
            // Video header & controls
            HStack(spacing: 14) {
                if item.sizeBytes > 0 {
                    LibraryImageView(path: LibraryLogic.contentPath(item.id))
                        .frame(width: 112, height: 63)
                        .clipShape(RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
                }

                VStack(alignment: .leading, spacing: 6) {
                    Text(transcript.title.isEmpty ? item.title : transcript.title)
                        .font(.system(size: theme.pointSize(.heading), weight: .semibold))
                        .lineLimit(2)
                    HStack(spacing: 8) {
                        if let channel = transcript.channel, !channel.isEmpty {
                            Text(channel)
                                .foregroundStyle(theme.palette.secondaryText)
                        }
                        if !transcript.language.isEmpty {
                            Text(transcript.autoGenerated ? "\(transcript.language.uppercased()) \u{00B7} Auto" : transcript.language.uppercased())
                                .padding(.horizontal, 6)
                                .padding(.vertical, 2)
                                .background(theme.palette.surface, in: Capsule())
                                .foregroundStyle(theme.palette.tertiaryText)
                        }
                        Text("\(transcript.lines.count) cues")
                            .monospacedDigit()
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                    .vesperText(.small, theme)
                }

                Spacer()

                Button {
                    let url = ReaderRetentionLogic.youtubeTimestampURL(
                        baseURL: transcript.url,
                        videoId: transcript.videoId,
                        startSeconds: activeTimestamp
                    )
                    context.openExternal(url)
                } label: {
                    Label("Open at \(ReaderRetentionLogic.formatTimestamp(activeTimestamp))", systemImage: "play.fill")
                }
                .buttonStyle(.vesper(.primary))
            }
            .padding(14)
            .background(theme.palette.surface)

            Divider().overlay(theme.palette.border)

            // Search bar
            HStack(spacing: 8) {
                Image(systemName: "magnifyingglass")
                    .foregroundStyle(theme.palette.tertiaryText)
                TextField("Search transcript cues\u{2026}", text: $transcriptQuery)
                    .textFieldStyle(.plain)
                    .vesperText(.body, theme)
                if !transcriptQuery.isEmpty {
                    Text("\(filtered.count) of \(transcript.lines.count)")
                        .vesperText(.small, theme)
                        .monospacedDigit()
                        .foregroundStyle(theme.palette.tertiaryText)
                    Button { transcriptQuery = "" } label: {
                        Image(systemName: "xmark.circle.fill")
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 8)
            .background(theme.swiftUIColor("surface-sunken", fallback: theme.palette.surface))

            Divider().overlay(theme.palette.border)

            if filtered.isEmpty {
                VStack(spacing: 8) {
                    Text(transcript.lines.isEmpty ? "No transcript lines available" : "No matching cues")
                        .font(.system(size: theme.pointSize(.body), weight: .medium))
                    Text(transcript.lines.isEmpty ? "YouTube didn\u{2019}t expose captions for this video." : "Try a shorter search term.")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 4) {
                        ForEach(Array(filtered.enumerated()), id: \.offset) { idx, line in
                            transcriptCueRow(line: line, index: idx, transcript: transcript)
                        }
                    }
                    .padding(12)
                }
            }
        }
    }

    private func transcriptCueRow(
        line: ReaderTranscriptLine,
        index: Int,
        transcript: ReaderTranscriptView
    ) -> some View {
        let isHighlighted = hoveredCueIndex == index || selectedCueIndex == index

        return HStack(alignment: .top, spacing: 10) {
            Button {
                activeTimestamp = line.start
                selectedCueIndex = index
                let url = ReaderRetentionLogic.youtubeTimestampURL(
                    baseURL: transcript.url,
                    videoId: transcript.videoId,
                    startSeconds: line.start
                )
                context.openExternal(url)
            } label: {
                Text(line.timestamp)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold, design: .monospaced))
                    .foregroundStyle(theme.palette.accent)
                    .padding(.horizontal, 7)
                    .padding(.vertical, 3)
                    .background(theme.swiftUIColor("accent-soft", fallback: theme.palette.selected), in: RoundedRectangle(cornerRadius: 5))
            }
            .buttonStyle(.plain)
            .help("Open video at \(line.timestamp)")

            VStack(alignment: .leading, spacing: 6) {
                Text(line.text)
                    .vesperText(.body, theme)
                    .foregroundStyle(theme.palette.text)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)

                if isHighlighted {
                    HStack(spacing: 10) {
                        Button {
                            highlightCue(line)
                        } label: {
                            Label("Highlight Cue", systemImage: "highlighter")
                        }
                        .buttonStyle(.plain)
                        .foregroundStyle(theme.palette.accent)

                        Button {
                            makeFlashcardFromCue(line)
                        } label: {
                            Label("Make Flashcard", systemImage: "rectangle.on.rectangle.angled")
                        }
                        .buttonStyle(.plain)
                        .foregroundStyle(theme.palette.secondaryText)

                        Button {
                            askPersona(quote: "[\(line.timestamp)] \(line.text)", note: nil)
                        } label: {
                            Label("Ask Persona", systemImage: "sparkles")
                        }
                        .buttonStyle(.plain)
                        .foregroundStyle(theme.palette.secondaryText)
                    }
                    .vesperText(.small, theme)
                }
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
        .background(
            isHighlighted ? theme.palette.surface : Color.clear,
            in: RoundedRectangle(cornerRadius: 8)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .stroke(isHighlighted ? theme.palette.border : Color.clear)
        )
        .contentShape(RoundedRectangle(cornerRadius: 8))
        .onTapGesture {
            activeTimestamp = line.start
            selectedCueIndex = index
        }
        .onHover { hovering in
            hoveredCueIndex = hovering ? index : (hoveredCueIndex == index ? nil : hoveredCueIndex)
        }
    }

    // MARK: Highlights & Notes Margin Panel

    private var notesMarginPanel: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(isVideo ? "Timestamped Notes" : "Highlights & Notes")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                Spacer()
                Text("\(annotations.count)")
                    .vesperText(.small, theme)
                    .monospacedDigit()
                    .foregroundStyle(theme.palette.tertiaryText)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 10)

            Divider().overlay(theme.palette.border)

            if !isVideo {
                articleHighlightComposer
                Divider().overlay(theme.palette.border)
            }

            if annotations.isEmpty {
                VStack(spacing: 8) {
                    Image(systemName: isVideo ? "bookmark" : "highlighter")
                        .font(.system(size: 20))
                        .foregroundStyle(theme.palette.tertiaryText)
                    Text(isVideo ? "No timestamped notes yet" : "No highlights yet")
                        .font(.system(size: theme.pointSize(.body), weight: .medium))
                    Text(isVideo
                         ? "Hover or click any caption cue to highlight a moment or create a flashcard."
                         : "Paste or type a key passage above to save a highlight and turn it into flashcards.")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                        .multilineTextAlignment(.center)
                }
                .padding(20)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 10) {
                        ForEach(annotations) { ann in
                            savedAnnotationCard(ann)
                        }
                    }
                    .padding(12)
                }
            }
        }
        .background(theme.palette.surface)
    }

    private var articleHighlightComposer: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("Capture Passage")
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(theme.palette.secondaryText)
                Spacer()
                Button("Paste") {
                    if let clip = NSPasteboard.general.string(forType: .string)?.trimmingCharacters(in: .whitespacesAndNewlines),
                       !clip.isEmpty {
                        quoteDraft = clip
                    }
                }
                .buttonStyle(.plain)
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.accent)
            }

            TextField("Quoted passage\u{2026}", text: $quoteDraft, axis: .vertical)
                .lineLimit(2...4)
                .textFieldStyle(.roundedBorder)
                .vesperText(.small, theme)

            TextField("Optional margin note\u{2026}", text: $noteDraft, axis: .vertical)
                .lineLimit(1...3)
                .textFieldStyle(.roundedBorder)
                .vesperText(.small, theme)

            HStack(spacing: 8) {
                ForEach(ReaderHighlightColor.allCases, id: \.self) { color in
                    Button {
                        colorDraft = color
                    } label: {
                        Circle()
                            .fill(color.swiftUIColor)
                            .frame(width: 14, height: 14)
                            .overlay(
                                Circle()
                                    .stroke(colorDraft == color ? theme.palette.text : Color.clear, lineWidth: 1.8)
                            )
                    }
                    .buttonStyle(.plain)
                }
                Spacer()
                Button("Save") {
                    saveArticleHighlight()
                }
                .buttonStyle(.vesper(.primary))
                .disabled(savingHighlight || (quoteDraft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && noteDraft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty))
            }
        }
        .padding(12)
    }

    private func savedAnnotationCard(_ ann: ReaderAnnotation) -> some View {
        let startSec = Self.doubleValue(ann.locator["start_sec"])
            ?? Self.doubleValue(ann.locator["timestamp_sec"])
            ?? Self.doubleValue(ann.locator["timestamp_s"])

        return HStack(alignment: .top, spacing: 8) {
            RoundedRectangle(cornerRadius: 2)
                .fill(ann.highlightColor.swiftUIColor)
                .frame(width: 4)

            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 6) {
                    if let startSec, isVideo {
                        Button {
                            activeTimestamp = startSec
                            if let transcript {
                                let url = ReaderRetentionLogic.youtubeTimestampURL(
                                    baseURL: transcript.url,
                                    videoId: transcript.videoId,
                                    startSeconds: startSec
                                )
                                context.openExternal(url)
                            }
                        } label: {
                            Text(ReaderRetentionLogic.formatTimestamp(startSec))
                                .font(.system(size: theme.pointSize(.small), weight: .semibold, design: .monospaced))
                                .foregroundStyle(theme.palette.accent)
                        }
                        .buttonStyle(.plain)
                    } else {
                        Text(ann.highlightColor.label)
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.tertiaryText)
                    }

                    Spacer()

                    Button {
                        createFlashcard(from: ann)
                    } label: {
                        Text("\u{2192} Flashcard")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                    }
                    .buttonStyle(.plain)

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
                    .help("Delete note")
                }

                if !ann.quote.isEmpty {
                    Text("\u{201C}\(ann.quote)\u{201D}")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.text)
                        .textSelection(.enabled)
                }

                if !ann.note.isEmpty {
                    Text(ann.note)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                        .textSelection(.enabled)
                }
            }
        }
        .padding(8)
        .background(theme.swiftUIColor("surface-sunken", fallback: theme.palette.surface), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
    }

    // MARK: Data Loading & Mutations

    private func loadContent() async {
        loading = true
        errorMessage = nil
        guard let client = context.store.client else {
            errorMessage = APIError.unauthorized.userMessage
            loading = false
            return
        }

        do {
            if isVideo {
                async let tr = client.send(ReaderRetentionAPI.getTranscript(itemId: item.id, url: item.url))
                async let anns: ReaderAnnotationListResponse? = try? await client.send(
                    ReaderRetentionAPI.listAnnotations(sourceKind: "video", sourceId: item.id, limit: 200)
                )
                let (loadedTranscript, loadedAnns) = try await (tr, anns)
                transcript = loadedTranscript
                annotations = loadedAnns?.annotations ?? []
                if let first = loadedTranscript.lines.first {
                    activeTimestamp = first.start
                }
            } else {
                async let art = client.send(ReaderRetentionAPI.getArticle(itemId: item.id, url: item.url))
                async let anns: ReaderAnnotationListResponse? = try? await client.send(
                    ReaderRetentionAPI.listAnnotations(sourceKind: "web", sourceId: item.id, limit: 200)
                )
                async let prog: ReaderProgress? = try? await client.send(
                    ReaderRetentionAPI.getProgress(sourceKind: "web", sourceId: item.id)
                )
                let (loadedArt, loadedAnns, loadedProg) = try await (art, anns, prog)
                article = loadedArt
                annotations = loadedAnns?.annotations ?? []
                progressPercent = max(loadedProg?.percent ?? 0, 10)
            }
            loading = false
        } catch is CancellationError {
            return
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            loading = false
        }
    }

    private func saveProgressSnapshot() {
        guard let client = context.store.client, !loading, errorMessage == nil else { return }
        let kind = sourceKind
        let sid = item.id
        let pct = isVideo ? (transcript.flatMap { $0.lengthSeconds > 0 ? min(100, (activeTimestamp / Double($0.lengthSeconds)) * 100) : nil } ?? progressPercent) : progressPercent
        let position: [String: JSONValue] = isVideo
            ? ["timestamp_sec": .double(activeTimestamp)]
            : ["percent": .double(pct)]

        Task {
            _ = try? await client.send(
                ReaderRetentionAPI.upsertProgress(
                    UpsertReaderProgressBody(sourceKind: kind, sourceId: sid, position: position, percent: pct)
                )
            )
        }
    }

    private func saveArticleHighlight() {
        guard let client = context.store.client else { return }
        let quote = quoteDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        let note = noteDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !quote.isEmpty || !note.isEmpty else { return }
        savingHighlight = true
        let color = colorDraft
        Task {
            defer { savingHighlight = false }
            do {
                let created = try await client.send(
                    ReaderRetentionAPI.createAnnotation(
                        CreateReaderAnnotationBody(
                            sourceKind: "web",
                            sourceId: item.id,
                            sourceTitle: displayTitle,
                            sourceUrl: sourceURL,
                            quote: quote,
                            note: note,
                            color: color,
                            locator: ["percent": .double(progressPercent)]
                        )
                    )
                )
                annotations.insert(created, at: 0)
                quoteDraft = ""
                noteDraft = ""
                context.showToast(ToastItemModel(id: "reader.hl.\(created.id)", title: "Highlight saved", tone: .success))
            } catch {
                context.showToast(ToastItemModel(id: "reader.hl.err", title: "Couldn\u{2019}t save highlight", description: (error as? APIError)?.userMessage, tone: .error))
            }
        }
    }

    private func highlightCue(_ line: ReaderTranscriptLine) {
        guard let client = context.store.client else { return }
        Task {
            do {
                let created = try await client.send(
                    ReaderRetentionAPI.createAnnotation(
                        CreateReaderAnnotationBody(
                            sourceKind: "video",
                            sourceId: item.id,
                            sourceTitle: displayTitle,
                            sourceUrl: sourceURL,
                            quote: line.text,
                            note: "",
                            color: .yellow,
                            locator: [
                                "start_sec": .double(line.start),
                                "end_sec": .double(line.start + line.dur),
                            ]
                        )
                    )
                )
                annotations.insert(created, at: 0)
                showsNotesPanel = true
                context.showToast(ToastItemModel(id: "reader.cue.\(created.id)", title: "Cue highlighted (\(line.timestamp))", tone: .success))
            } catch {
                context.showToast(ToastItemModel(id: "reader.cue.err", title: "Couldn\u{2019}t highlight cue", description: (error as? APIError)?.userMessage, tone: .error))
            }
        }
    }

    private func makeFlashcardFromCue(_ line: ReaderTranscriptLine) {
        guard let client = context.store.client else { return }
        Task {
            do {
                let created = try await client.send(
                    ReaderRetentionAPI.createAnnotation(
                        CreateReaderAnnotationBody(
                            sourceKind: "video",
                            sourceId: item.id,
                            sourceTitle: displayTitle,
                            sourceUrl: sourceURL,
                            quote: line.text,
                            note: "At \(line.timestamp)",
                            color: .blue,
                            locator: [
                                "start_sec": .double(line.start),
                                "end_sec": .double(line.start + line.dur),
                            ]
                        )
                    )
                )
                annotations.insert(created, at: 0)
                let card = try await client.send(
                    ReaderRetentionAPI.createCardFromAnnotation(annotationId: created.id, deck: displayTitle)
                )
                context.showToast(ToastItemModel(id: "reader.cue.card.\(card.id)", title: "Added to FSRS-5 flashcards", description: "Deck: \(card.deck)", tone: .success))
            } catch {
                context.showToast(ToastItemModel(id: "reader.cue.card.err", title: "Couldn\u{2019}t create flashcard", description: (error as? APIError)?.userMessage, tone: .error))
            }
        }
    }

    private func createFlashcard(from ann: ReaderAnnotation) {
        guard let client = context.store.client else { return }
        Task {
            do {
                let card = try await client.send(
                    ReaderRetentionAPI.createCardFromAnnotation(annotationId: ann.id, deck: displayTitle)
                )
                context.showToast(ToastItemModel(id: "reader.card.\(card.id)", title: "Added to FSRS-5 flashcards", description: "Deck: \(card.deck)", tone: .success))
            } catch {
                context.showToast(ToastItemModel(id: "reader.card.err.\(ann.id)", title: "Couldn\u{2019}t create flashcard", description: (error as? APIError)?.userMessage, tone: .error))
            }
        }
    }

    private func deleteAnnotation(_ ann: ReaderAnnotation) {
        guard let client = context.store.client else { return }
        Task {
            do {
                _ = try await client.send(ReaderRetentionAPI.deleteAnnotation(id: ann.id))
                annotations.removeAll { $0.id == ann.id }
            } catch {
                context.showToast(ToastItemModel(id: "reader.del.err.\(ann.id)", title: "Couldn\u{2019}t delete note", description: (error as? APIError)?.userMessage, tone: .error))
            }
        }
    }

    private func askPersona(quote: String, note: String?) {
        let prompt = ReaderRetentionLogic.askPersonaPrompt(sourceTitle: displayTitle, quote: quote, note: note)
        context.copyToClipboard(prompt)
        if let win = context.window() {
            win.openCompanionChat(win.companionChatId)
            context.showToast(ToastItemModel(id: "reader.ask", title: "Prompt copied for Companion Chat", description: "Paste into chat to discuss this passage.", tone: .success))
        } else {
            context.showToast(ToastItemModel(id: "reader.ask", title: "Prompt copied to clipboard", tone: .success))
        }
    }

    private func toggleDoneStatus() {
        let next: API.LibraryLinkStatus = isDone ? .toRead : .done
        isDone = (next == .done)
        if next == .done {
            progressPercent = 100
            saveProgressSnapshot()
        }
        if let onToggleDone {
            onToggleDone(next)
        } else {
            Task {
                do {
                    _ = try await context.store.mutate(
                        API.setLibraryLinkStatus(itemId: item.id, body: .init(status: next)),
                        invalidating: QueryInvalidation(resources: ["library"])
                    )
                } catch {
                    vlog("reader: setLibraryLinkStatus(\(item.id)) failed: \(error)")
                    let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
                    context.showToast(ToastItemModel(id: "reader.status.err.\(item.id)", title: "Couldn\u{2019}t update reading status", description: msg, tone: .error))
                }
            }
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
}
