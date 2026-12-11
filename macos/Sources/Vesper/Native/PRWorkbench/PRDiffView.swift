import SwiftUI
import VesperCore

/// Callbacks invoked by `PRDiffView` for inline review mutations.
struct PRDiffActions {
    var onAddComment: @MainActor (_ path: String, _ line: Int, _ side: String, _ body: String) async -> Bool
    var onUpdateComment: @MainActor (_ commentId: String, _ body: String) async -> Bool
    var onDeleteComment: @MainActor (_ commentId: String) async -> Bool
    var onPromoteSuggestion: @MainActor (_ commentId: String, _ editedBody: String) async -> Bool
    var onDismissSuggestion: @MainActor (_ commentId: String) async -> Bool
    var onReplyThread: @MainActor (_ inReplyToId: Int64, _ body: String) async -> Bool
    var onResolveThread: @MainActor (_ threadNodeId: String, _ resolved: Bool) async -> Bool
    var onLoadFileContent: @MainActor (_ path: String) async -> Result<PRFileContent, Error>
}

/// The focus reader's diff of one `PRFile`: unified or before/after split, with the words that
/// changed inside a replaced line marked. AI notes, your draft comments and GitHub threads sit in
/// a lane beside the lines they're about, or inline under them when the window is too narrow.
struct PRDiffView: View {
    enum Mode: String, CaseIterable, Identifiable {
        case unified
        case split

        var id: String { rawValue }
        var label: String { self == .unified ? "Unified" : "Split" }
    }

    /// A request from outside (the C key) to start a comment on a line.
    struct CommentRequest: Equatable {
        var line: Int
        var side: String
        var token = UUID()
    }

    enum NoteFilter: String, CaseIterable, Identifiable {
        case all, ai, threads, drafts

        var id: String { rawValue }
        var label: String {
            switch self {
            case .all: "All"
            case .ai: "AI"
            case .threads: "Threads"
            case .drafts: "Drafts"
            }
        }
    }

    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let file: PRFile
    let comments: [PRReviewCommentRecord]
    let threads: [PRReviewThreadItem]
    var mode: Mode = .unified
    var notesInMargin = true
    /// The line the reader is on, as a `PRDiffReadingLogic.anchorKey`.
    var focusedAnchor: String?
    var commentRequest: CommentRequest?
    var cachedFileContent: PRFileContent? = nil
    let actions: PRDiffActions

    static let coordinateSpace = "pr-diff"

    @State private var composerTarget: ComposerTarget?
    @State private var composerText = ""
    @State private var submittingComposer = false

    @State private var editingCommentId: String?
    @State private var editingCommentText = ""
    @State private var promotingSuggestionId: String?
    @State private var promotingSuggestionText = ""
    @State private var busyIds: Set<String> = []

    @State private var collapsedSuggestionIds: Set<String> = []
    @State private var expandedResolvedThreadIds: Set<String> = []
    @State private var replyingThreadId: String?
    @State private var replyText = ""

    @State private var noteFilter: NoteFilter = .all
    @State private var noteAnchors: [String: CGFloat] = [:]
    @State private var codeViewportWidth: CGFloat = 0

    @State private var highlightedKey = ""
    @State private var highlightedLines: [String: [[CodeToken]]] = [:]
    @State private var parseCache = ParsedPatchCache()

    @State private var loadedFileContent: PRFileContent? = nil
    @State private var gapExpansions: [Int: PRDiffReadingLogic.GapExpansion] = [:]
    @State private var loadingGapId: Int? = nil
    @State private var gapError: (gapId: Int, message: String)? = nil
    @State private var expandedHighlights: [Int: [CodeToken]] = [:]

    private struct ComposerTarget: Equatable {
        var line: Int
        var side: String
    }

    /// One parse of the patch and everything the reader derives from it.
    struct ParsedPatch {
        var hunks: [RunFilesLogic.DiffHunk] = []
        /// Word-level changes by hunk id, then row id.
        var wordChanges: [Int: [Int: [Range<Int>]]] = [:]
        /// Each row's index into its hunk's highlighted lines, by hunk id, then row id.
        var tokenIndex: [Int: [Int: Int]] = [:]
        var splitRows: [Int: [PRDiffReadingLogic.SplitRow]] = [:]
    }

    @MainActor
    private final class ParsedPatchCache {
        private var key = ""
        private var parsed = ParsedPatch()

        func parse(key: String, patch: String) -> ParsedPatch {
            guard self.key != key else { return parsed }
            self.key = key
            var next = ParsedPatch()
            next.hunks = RunFilesLogic.parseHunks(patch)
            for hunk in next.hunks {
                next.wordChanges[hunk.id] = PRDiffReadingLogic.wordChanges(hunk.rows)
                next.splitRows[hunk.id] = PRDiffReadingLogic.splitRows(hunk.rows)
                var index = 0
                var indices: [Int: Int] = [:]
                for row in hunk.rows where row.kind != .hunk && row.kind != .meta {
                    indices[row.id] = index
                    index += 1
                }
                next.tokenIndex[hunk.id] = indices
            }
            parsed = next
            return next
        }
    }

    /// A note in the lane: one AI suggestion, draft comment or GitHub thread on one line.
    struct NoteEntry: Identifiable {
        enum Kind {
            case suggestion(PRReviewCommentRecord)
            case draft(PRReviewCommentRecord)
            case thread(PRReviewThreadItem)
        }

        var line: Int
        var side: String
        var kind: Kind

        var anchor: String { PRDiffReadingLogic.anchorKey(side: side, line: line) }
        var id: String {
            switch kind {
            case .suggestion(let c), .draft(let c): "c:\(c.id)"
            case .thread(let t): "t:\(t.id)"
            }
        }

        func matches(_ filter: NoteFilter) -> Bool {
            switch (filter, kind) {
            case (.all, _), (.ai, .suggestion), (.threads, .thread), (.drafts, .draft): true
            default: false
            }
        }
    }

    var body: some View {
        let p = theme.palette
        let annotationsByLine = PRWorkbenchLogic.inlineAnnotations(
            for: file.filename,
            draftComments: comments,
            ghThreads: threads
        )
        let patchKey = "\(file.filename):\(ChatCodeReviewLogic.contentFingerprint(file.patch))"

        Group {
            if file.patch.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                emptyPatchBody(p: p)
            } else {
                let parsed = parseCache.parse(key: patchKey, patch: file.patch)
                let activeHighlights = highlightedKey == patchKey ? highlightedLines : [:]
                let entries = noteEntries(annotationsByLine)

                HStack(alignment: .top, spacing: 0) {
                    codeColumn(parsed: parsed, highlights: activeHighlights, annotationsByLine: annotationsByLine, p: p)
                        .frame(maxWidth: .infinity, alignment: .topLeading)

                    if notesInMargin {
                        Rectangle().fill(p.border).frame(width: 1)
                        notesLane(entries, p: p)
                            .frame(width: PRDiffReadingLogic.notesLaneWidth, alignment: .topLeading)
                    }
                }
                .coordinateSpace(.named(Self.coordinateSpace))
                .onPreferenceChange(PRNoteAnchorKey.self) { noteAnchors = $0 }
                .task(id: patchKey) {
                    await highlightPatch(key: patchKey)
                }
            }
        }
        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .onChange(of: commentRequest) { _, request in
            guard let request, request.line > 0 else { return }
            composerTarget = ComposerTarget(line: request.line, side: request.side)
            composerText = ""
        }
        .onChange(of: patchKey) { _, _ in
            loadedFileContent = nil
            gapExpansions = [:]
            loadingGapId = nil
            gapError = nil
            expandedHighlights = [:]
        }
    }

    private var codeFont: Font {
        .system(size: theme.pointSize(.mono) + 1, design: .monospaced)
    }

    private var lineNumberFont: Font {
        .system(size: theme.pointSize(.mono) - 0.5, design: .monospaced)
    }

    private var addColor: Color { theme.swiftUIColor("state-done", fallback: .green) }
    private var removeColor: Color { theme.swiftUIColor("pill-blocked-fg", fallback: .red) }
    private var sunken: Color { theme.swiftUIColor("surface-sunken", fallback: theme.palette.background) }

    private func emptyPatchBody(p: NativePalette) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "doc.plaintext")
                .foregroundStyle(p.tertiaryText)
            Text(file.status == "renamed" ? "File renamed without content changes." : "Binary file or diff omitted by GitHub.")
                .font(.system(size: 12.5))
                .foregroundStyle(p.secondaryText)
            Spacer()
            if !file.blobUrl.isEmpty {
                Button("View on GitHub") {
                    context.openExternal(file.blobUrl)
                }
                .buttonStyle(.vesper(.outline))
                .controlSize(.small)
            }
        }
        .padding(14)
    }

    // MARK: - Code column

    private var activeFileContent: PRFileContent? {
        loadedFileContent ?? cachedFileContent
    }

    @ViewBuilder
    private func codeColumn(
        parsed: ParsedPatch,
        highlights: [String: [[CodeToken]]],
        annotationsByLine: [Int: PRLineAnnotationBucket],
        p: NativePalette
    ) -> some View {
        let palette = CodePalette(theme: theme)
        let fileContent = activeFileContent
        let fileLines = fileContent?.lines ?? []
        let gaps = PRDiffReadingLogic.diffGaps(parsed.hunks, totalNewLines: fileContent.map { $0.lines.count })
        let gapsByHunkId = Dictionary(uniqueKeysWithValues: gaps.map { (Int($0.hunkId), $0) })
        let expandedByGapId: [Int: PRDiffReadingLogic.ExpandedGapRows] = Dictionary(
            uniqueKeysWithValues: gaps.map { gap in
                let gapId = Int(gap.hunkId)
                let expansion = gapExpansions[gapId] ?? PRDiffReadingLogic.GapExpansion(top: 0, bottom: 0)
                if expansion.top == 0 && expansion.bottom == 0 {
                    return (gapId, PRDiffReadingLogic.ExpandedGapRows(remaining: Int(max(0, gap.newEnd - gap.newStart))))
                }
                return (gapId, PRDiffReadingLogic.gapExpandedRows(gap, expansion: expansion, fileLines: fileLines))
            }
        )
        let allExpandedRows = expandedByGapId.values.flatMap { $0.topRows + $0.bottomRows }
        let trailingGap = gapsByHunkId[PRDiffReadingLogic.trailingGapHunkId]
        let canLoadTrailing = fileContent == nil && file.status != "removed" && file.status != "added" && !parsed.hunks.isEmpty

        let rows = VStack(alignment: .leading, spacing: 0) {
            ForEach(parsed.hunks) { hunk in
                let gap = gapsByHunkId[hunk.id]
                let expanded = expandedByGapId[hunk.id]
                let enclosing = PRDiffReadingLogic.hunkContext(hunk.header)

                if let topRows = expanded?.topRows, !topRows.isEmpty {
                    expandedContextRows(topRows, annotationsByLine: annotationsByLine, palette: palette, p: p)
                }

                if let gap, let expanded {
                    if expanded.remaining > 0 {
                        hunkGapBar(
                            gap: gap,
                            remaining: expanded.remaining,
                            enclosing: enclosing,
                            parsed: parsed,
                            p: p
                        )
                    }
                } else if !enclosing.isEmpty {
                    hunkEnclosingHeader(enclosing, p: p)
                }

                if let bottomRows = expanded?.bottomRows, !bottomRows.isEmpty {
                    expandedContextRows(bottomRows, annotationsByLine: annotationsByLine, palette: palette, p: p)
                }

                let tokenLines = highlights["hunk:\(hunk.id)"]
                let changes = parsed.wordChanges[hunk.id] ?? [:]
                let indices = parsed.tokenIndex[hunk.id] ?? [:]
                let tokens: (RunFilesLogic.DiffRow) -> [CodeToken]? = { row in
                    guard let lines = tokenLines, let i = indices[row.id], i < lines.count else { return nil }
                    return lines[i]
                }

                switch mode {
                case .unified:
                    ForEach(hunk.rows.filter { $0.kind != .hunk && $0.kind != .meta }) { row in
                        unifiedRowSection(
                            row: row, tokens: tokens(row), changed: changes[row.id] ?? [],
                            annotationsByLine: annotationsByLine, palette: palette, p: p
                        )
                    }
                case .split:
                    ForEach(parsed.splitRows[hunk.id] ?? []) { splitRow in
                        splitRowSection(
                            splitRow: splitRow, tokens: tokens, changes: changes,
                            annotationsByLine: annotationsByLine, palette: palette, p: p
                        )
                    }
                }
            }

            if let trailingGap, let expanded = expandedByGapId[PRDiffReadingLogic.trailingGapHunkId] {
                if !expanded.topRows.isEmpty {
                    expandedContextRows(expanded.topRows, annotationsByLine: annotationsByLine, palette: palette, p: p)
                }
                if expanded.remaining > 0 {
                    hunkGapBar(
                        gap: trailingGap,
                        remaining: expanded.remaining,
                        enclosing: "",
                        parsed: parsed,
                        p: p
                    )
                }
            } else if canLoadTrailing {
                trailingLoadGapBar(parsed: parsed, p: p)
            }

            if !notesInMargin {
                let orphans = orphanAnnotations(annotationsByLine, hunks: parsed.hunks, expandedRows: allExpandedRows)
                if !orphans.isEmpty {
                    orphanAnnotationsSection(orphans, p: p)
                }
            }
        }
        .textSelection(.enabled)

        switch mode {
        case .unified:
            // Unified lines don't wrap: the column scrolls sideways, and every row is at least
            // as wide as the column so its colour runs the full width.
            ScrollView(.horizontal, showsIndicators: true) {
                PRFillWidthLayout(minWidth: max(680, codeViewportWidth)) { rows }
            }
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { codeViewportWidth = $0 }
        case .split:
            // Two columns side by side wrap their lines instead of scrolling.
            rows
        }
    }

    @ViewBuilder
    private func expandedContextRows(
        _ rows: [RunFilesLogic.DiffRow],
        annotationsByLine: [Int: PRLineAnnotationBucket],
        palette: CodePalette,
        p: NativePalette
    ) -> some View {
        let tokens: (RunFilesLogic.DiffRow) -> [CodeToken]? = { row in
            row.newLine.flatMap { expandedHighlights[$0] }
        }
        switch mode {
        case .unified:
            ForEach(rows) { row in
                unifiedRowSection(
                    row: row,
                    tokens: tokens(row),
                    changed: [],
                    annotationsByLine: annotationsByLine,
                    palette: palette,
                    p: p
                )
            }
        case .split:
            ForEach(rows) { row in
                splitRowSection(
                    splitRow: PRDiffReadingLogic.SplitRow(left: row, right: row),
                    tokens: tokens,
                    changes: [:],
                    annotationsByLine: annotationsByLine,
                    palette: palette,
                    p: p
                )
            }
        }
    }

    private func hunkEnclosingHeader(_ enclosing: String, p: NativePalette) -> some View {
        HStack(spacing: 10) {
            Text(enclosing)
                .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                .foregroundStyle(p.tertiaryText)
                .lineLimit(1)
                .truncationMode(.tail)
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 6)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(sunken)
    }

    private func hunkGapBar(
        gap: PRDiffReadingLogic.Gap,
        remaining: Int,
        enclosing: String,
        parsed: ParsedPatch,
        p: NativePalette
    ) -> some View {
        let gapId = Int(gap.hunkId)
        let isLoading = loadingGapId == gapId
        let step = PRDiffReadingLogic.defaultGapExpandStep
        let errorMsg = gapError?.gapId == gapId ? gapError?.message : nil

        return HStack(spacing: 8) {
            if isLoading {
                ProgressView()
                    .controlSize(.mini)
                Text("Loading context\u{2026}")
                    .font(.system(size: 11.5, weight: .medium))
                    .foregroundStyle(p.secondaryText)
            } else if remaining <= step {
                gapActionButton(
                    label: "Expand \(remaining) unchanged \(remaining == 1 ? "line" : "lines")",
                    systemImage: "arrow.up.and.down",
                    p: p
                ) {
                    Task { await expandGap(gapId: gapId, direction: .all, parsed: parsed) }
                }
            } else {
                Text("\(remaining) unchanged lines")
                    .font(.system(size: 11.5, weight: .medium))
                    .foregroundStyle(p.secondaryText)

                if gap.canExpandDown {
                    gapActionButton(label: "\(step) down", systemImage: "arrow.down", p: p) {
                        Task { await expandGap(gapId: gapId, direction: .down, parsed: parsed) }
                    }
                }
                if gap.canExpandUp {
                    gapActionButton(label: "\(step) up", systemImage: "arrow.up", p: p) {
                        Task { await expandGap(gapId: gapId, direction: .up, parsed: parsed) }
                    }
                }
                gapActionButton(label: "All", systemImage: "arrow.up.and.down", p: p) {
                    Task { await expandGap(gapId: gapId, direction: .all, parsed: parsed) }
                }
            }

            if let errorMsg {
                Text(errorMsg)
                    .font(.system(size: 11))
                    .foregroundStyle(removeColor)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .help(errorMsg)
            }

            if !enclosing.isEmpty {
                Text(enclosing)
                    .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 5)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(sunken)
    }

    private func trailingLoadGapBar(parsed: ParsedPatch, p: NativePalette) -> some View {
        let gapId = PRDiffReadingLogic.trailingGapHunkId
        let isLoading = loadingGapId == gapId
        let errorMsg = gapError?.gapId == gapId ? gapError?.message : nil

        return HStack(spacing: 8) {
            if isLoading {
                ProgressView()
                    .controlSize(.mini)
                Text("Loading lines below\u{2026}")
                    .font(.system(size: 11.5, weight: .medium))
                    .foregroundStyle(p.secondaryText)
            } else {
                gapActionButton(label: "Expand unchanged lines below", systemImage: "arrow.down", p: p) {
                    Task { await expandGap(gapId: gapId, direction: .down, parsed: parsed) }
                }
            }
            if let errorMsg {
                Text(errorMsg)
                    .font(.system(size: 11))
                    .foregroundStyle(removeColor)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .help(errorMsg)
            }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 5)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(sunken)
    }

    private func gapActionButton(
        label: String,
        systemImage: String,
        p: NativePalette,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Label(label, systemImage: systemImage)
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(p.accent)
                .padding(.horizontal, 7)
                .padding(.vertical, 2.5)
                .background(p.accent.opacity(0.08), in: RoundedRectangle(cornerRadius: 5))
                .contentShape(RoundedRectangle(cornerRadius: 5))
        }
        .buttonStyle(.plain)
        .disabled(loadingGapId != nil)
    }

    private func expandGap(
        gapId: Int,
        direction: PRDiffReadingLogic.GapExpandDirection,
        parsed: ParsedPatch
    ) async {
        let content: PRFileContent
        if let existing = activeFileContent {
            content = existing
        } else {
            loadingGapId = gapId
            gapError = nil
            defer { loadingGapId = nil }
            switch await actions.onLoadFileContent(file.filename) {
            case .success(let fetched):
                loadedFileContent = fetched
                content = fetched
            case .failure(let error):
                let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
                gapError = (gapId, msg)
                return
            }
        }

        let gaps = PRDiffReadingLogic.diffGaps(parsed.hunks, totalNewLines: content.lines.count)
        guard let gap = gaps.first(where: { Int($0.hunkId) == gapId }) else { return }
        let current = gapExpansions[gapId] ?? PRDiffReadingLogic.GapExpansion(top: 0, bottom: 0)
        let next = PRDiffReadingLogic.expandGap(gap, current: current, direction: direction)
        gapExpansions[gapId] = next

        let expanded = PRDiffReadingLogic.gapExpandedRows(gap, expansion: next, fileLines: content.lines)
        await highlightExpandedRows(expanded.topRows + expanded.bottomRows)
    }

    private func highlightExpandedRows(_ rows: [RunFilesLogic.DiffRow]) async {
        guard let language = RunFilesLogic.language(forPath: file.filename) else { return }
        let unhighlighted = rows.filter { row in
            guard let line = row.newLine else { return false }
            return expandedHighlights[line] == nil
        }
        guard !unhighlighted.isEmpty else { return }
        let code = unhighlighted.map(\.text).joined(separator: "\n")
        guard let tokens = await CodeHighlighter.shared.highlight(code, language: language) else { return }
        guard !Task.isCancelled else { return }
        var updated = expandedHighlights
        for (idx, row) in unhighlighted.enumerated() where idx < tokens.count {
            if let line = row.newLine {
                updated[line] = tokens[idx]
            }
        }
        expandedHighlights = updated
    }

    // MARK: Unified rows

    @ViewBuilder
    private func unifiedRowSection(
        row: RunFilesLogic.DiffRow,
        tokens: [CodeToken]?,
        changed: [Range<Int>],
        annotationsByLine: [Int: PRLineAnnotationBucket],
        palette: CodePalette,
        p: NativePalette
    ) -> some View {
        let side = row.kind == .deletion ? "LEFT" : "RIGHT"
        let line = (side == "LEFT" ? row.oldLine : row.newLine) ?? 0
        let key = PRDiffReadingLogic.anchorKey(side: side, line: line)
        let bucket = line > 0 ? (annotationsByLine[line]?.matching(side: side) ?? PRLineAnnotationBucket()) : PRLineAnnotationBucket()
        let composing = line > 0 && composerTarget == ComposerTarget(line: line, side: side)

        VStack(alignment: .leading, spacing: 0) {
            PRDiffHoverRow { hovered in
                HStack(alignment: .firstTextBaseline, spacing: 0) {
                    commentButton(hovered: hovered, line: line, side: side, hasNotes: !bucket.isEmpty, p: p)
                    lineNumber(row.oldLine, p: p)
                    lineNumber(row.newLine, p: p)
                    changeMarker(row.kind)
                    codeText(row.text, tokens: tokens, changed: changed, kind: row.kind, palette: palette)
                        .fixedSize(horizontal: true, vertical: false)
                        .padding(.trailing, 16)
                    Spacer(minLength: 0)
                }
                .padding(.vertical, 2.5)
                .background(rowBackground(row.kind, focused: focusedAnchor == key, p: p))
                .overlay(alignment: .leading) { changeBar(row.kind, focused: focusedAnchor == key, p: p) }
            }
            .background { if notesInMargin && !bucket.isEmpty { anchorReporter([key]) } }
            .id(Self.scrollId(file.filename, key))

            if (!notesInMargin && !bucket.isEmpty) || composing {
                inlineNotes(bucket: notesInMargin ? PRLineAnnotationBucket() : bucket, composer: composing ? ComposerTarget(line: line, side: side) : nil, p: p)
            }
        }
    }

    /// The scroll target for a line, shared with the screen's ScrollViewReader.
    static func scrollId(_ path: String, _ anchorKey: String) -> String {
        "line:\(path):\(anchorKey)"
    }

    // MARK: Split rows

    @ViewBuilder
    private func splitRowSection(
        splitRow: PRDiffReadingLogic.SplitRow,
        tokens: (RunFilesLogic.DiffRow) -> [CodeToken]?,
        changes: [Int: [Range<Int>]],
        annotationsByLine: [Int: PRLineAnnotationBucket],
        palette: CodePalette,
        p: NativePalette
    ) -> some View {
        let leftLine = splitRow.left?.oldLine ?? 0
        let rightLine = splitRow.right?.newLine ?? 0
        // A context line is one line on both sides: its notes live on the right.
        let leftIsContext = splitRow.left?.kind == .context
        let leftBucket = !leftIsContext && leftLine > 0
            ? (annotationsByLine[leftLine]?.matching(side: "LEFT") ?? PRLineAnnotationBucket()) : PRLineAnnotationBucket()
        let rightBucket = rightLine > 0
            ? (annotationsByLine[rightLine]?.matching(side: "RIGHT") ?? PRLineAnnotationBucket()) : PRLineAnnotationBucket()
        let leftKey = PRDiffReadingLogic.anchorKey(side: "LEFT", line: leftLine)
        let rightKey = PRDiffReadingLogic.anchorKey(side: "RIGHT", line: rightLine)
        let composer: ComposerTarget? = {
            guard let target = composerTarget else { return nil }
            if target.side == "LEFT", target.line == leftLine, leftLine > 0, !leftIsContext { return target }
            if target.side == "RIGHT", target.line == rightLine, rightLine > 0 { return target }
            return nil
        }()
        let anchored = [leftBucket.isEmpty ? nil : leftKey, rightBucket.isEmpty ? nil : rightKey].compactMap { $0 }

        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .top, spacing: 0) {
                splitCell(splitRow.left, side: "LEFT", key: leftKey,
                          hasNotes: !leftBucket.isEmpty, tokens: tokens, changes: changes, palette: palette, p: p)
                Rectangle().fill(p.border).frame(width: 1)
                splitCell(splitRow.right, side: "RIGHT", key: rightKey,
                          hasNotes: !rightBucket.isEmpty, tokens: tokens, changes: changes, palette: palette, p: p)
            }
            .fixedSize(horizontal: false, vertical: true)
            .background { if notesInMargin && !anchored.isEmpty { anchorReporter(anchored) } }

            if !notesInMargin || composer != nil {
                let bucket = notesInMargin ? PRLineAnnotationBucket() : PRLineAnnotationBucket(
                    suggestions: leftBucket.suggestions + rightBucket.suggestions,
                    draftComments: leftBucket.draftComments + rightBucket.draftComments,
                    threads: leftBucket.threads + rightBucket.threads
                )
                if !bucket.isEmpty || composer != nil {
                    inlineNotes(bucket: bucket, composer: composer, p: p)
                }
            }
        }
    }

    @ViewBuilder
    private func splitCell(
        _ row: RunFilesLogic.DiffRow?,
        side: String,
        key: String,
        hasNotes: Bool,
        tokens: (RunFilesLogic.DiffRow) -> [CodeToken]?,
        changes: [Int: [Range<Int>]],
        palette: CodePalette,
        p: NativePalette
    ) -> some View {
        if let row {
            let line = (side == "LEFT" ? row.oldLine : row.newLine) ?? 0
            let commentSide = side == "LEFT" && row.kind == .context ? "RIGHT" : side
            let commentLine = commentSide == "RIGHT" ? (row.newLine ?? line) : line
            let rowTokens = tokens(row)
            PRDiffHoverRow { hovered in
                HStack(alignment: .firstTextBaseline, spacing: 0) {
                    commentButton(hovered: hovered, line: commentLine, side: commentSide, hasNotes: hasNotes, p: p)
                    lineNumber(line, p: p)
                    changeMarker(row.kind)
                    codeText(row.text, tokens: rowTokens, changed: changes[row.id] ?? [], kind: row.kind, palette: palette)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.trailing, 10)
                }
                .padding(.vertical, 2.5)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                .background(rowBackground(row.kind, focused: focusedAnchor == key, p: p))
                .overlay(alignment: .leading) { changeBar(row.kind, focused: focusedAnchor == key, p: p) }
            }
            .id(Self.scrollId(file.filename, key))
        } else {
            sunken.opacity(0.7)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .accessibilityHidden(true)
        }
    }

    // MARK: Row parts

    @ViewBuilder
    private func commentButton(hovered: Bool, line: Int, side: String, hasNotes: Bool, p: NativePalette) -> some View {
        if line > 0 {
            Button {
                composerTarget = ComposerTarget(line: line, side: side)
                composerText = ""
            } label: {
                Image(systemName: hasNotes ? "text.bubble.fill" : "plus.circle.fill")
                    .font(.system(size: 11))
                    .foregroundStyle(hasNotes || hovered ? p.accent : Color.clear)
                    .frame(width: 22, alignment: .center)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help("Comment on line \(line)")
            .accessibilityLabel("Comment on line \(line)")
        } else {
            Color.clear.frame(width: 22, height: 1)
        }
    }

    private func lineNumber(_ number: Int?, p: NativePalette) -> some View {
        // A blank, not an empty string: an empty Text has no baseline, and in a
        // first-baseline row it pushes the row taller than its neighbours.
        Text(number.map(String.init) ?? " ")
            .font(lineNumberFont)
            .foregroundStyle(p.tertiaryText)
            .frame(width: 40, alignment: .trailing)
            .padding(.trailing, 4)
    }

    private func changeMarker(_ kind: RunFilesLogic.DiffRowKind) -> some View {
        Text(kind == .addition ? "+" : (kind == .deletion ? "\u{2212}" : " "))
            .font(codeFont.weight(.semibold))
            .foregroundStyle(kind == .addition ? addColor : removeColor)
            .frame(width: 22, alignment: .center)
            .accessibilityLabel(kind == .addition ? "Added" : (kind == .deletion ? "Removed" : ""))
    }

    private func rowBackground(_ kind: RunFilesLogic.DiffRowKind, focused: Bool, p: NativePalette) -> Color {
        if focused { return p.accent.opacity(0.16) }
        switch kind {
        case .addition: return addColor.opacity(0.12)
        case .deletion: return removeColor.opacity(0.12)
        case .context, .hunk, .meta: return .clear
        }
    }

    @ViewBuilder
    private func changeBar(_ kind: RunFilesLogic.DiffRowKind, focused: Bool, p: NativePalette) -> some View {
        if focused {
            Rectangle().fill(p.accent).frame(width: 3)
        } else if kind == .addition || kind == .deletion {
            Rectangle().fill((kind == .addition ? addColor : removeColor).opacity(0.8)).frame(width: 3)
        }
    }

    private func anchorReporter(_ keys: [String]) -> some View {
        GeometryReader { geo in
            let top = geo.frame(in: .named(Self.coordinateSpace)).minY
            Color.clear.preference(
                key: PRNoteAnchorKey.self,
                value: Dictionary(keys.map { ($0, top) }, uniquingKeysWith: { first, _ in first })
            )
        }
    }

    private func codeText(
        _ line: String,
        tokens: [CodeToken]?,
        changed: [Range<Int>],
        kind: RunFilesLogic.DiffRowKind,
        palette: CodePalette
    ) -> Text {
        var attributed: AttributedString
        if let tokens, !tokens.isEmpty {
            attributed = AttributedString()
            for token in tokens {
                var part = AttributedString(token.content)
                let rawHex = theme.mode == .dark ? token.dark : token.light
                if let rgba = RGBA(hex: palette.color(for: rawHex)) {
                    part.foregroundColor = Color(.sRGB, red: rgba.red, green: rgba.green, blue: rgba.blue, opacity: rgba.alpha)
                } else {
                    part.foregroundColor = theme.palette.text
                }
                attributed.append(part)
            }
        } else {
            attributed = AttributedString(line.isEmpty ? " " : line)
            attributed.foregroundColor = theme.palette.text
        }

        if !changed.isEmpty {
            let mark = (kind == .addition ? addColor : removeColor).opacity(0.36)
            let count = attributed.characters.count
            for range in changed where range.upperBound <= count {
                let lower = attributed.characters.index(attributed.startIndex, offsetBy: range.lowerBound)
                let upper = attributed.characters.index(attributed.startIndex, offsetBy: range.upperBound)
                attributed[lower..<upper].backgroundColor = mark
            }
        }
        return Text(attributed).font(codeFont)
    }

    // MARK: - Notes

    private func noteEntries(_ annotationsByLine: [Int: PRLineAnnotationBucket]) -> [NoteEntry] {
        var entries: [NoteEntry] = []
        for line in annotationsByLine.keys.sorted() {
            guard let full = annotationsByLine[line] else { continue }
            for side in ["LEFT", "RIGHT"] {
                let bucket = full.matching(side: side)
                entries += bucket.suggestions.map { NoteEntry(line: line, side: side, kind: .suggestion($0)) }
                entries += bucket.threads.map { NoteEntry(line: line, side: side, kind: .thread($0)) }
                entries += bucket.draftComments.map { NoteEntry(line: line, side: side, kind: .draft($0)) }
            }
        }
        // Top to bottom as drawn: old (LEFT) and new (RIGHT) line numbers don't compare, but
        // their rows' positions do. Notes on lines outside the diff go last.
        let anchors = noteAnchors
        return entries.enumerated().sorted { a, b in
            switch (anchors[a.element.anchor], anchors[b.element.anchor]) {
            case let (ya?, yb?) where ya != yb: return ya < yb
            case (.some, nil): return true
            case (nil, .some): return false
            default: return a.offset < b.offset
            }
        }.map(\.element)
    }

    private func notesLane(_ entries: [NoteEntry], p: NativePalette) -> some View {
        let visible = entries.filter { $0.matches(noteFilter) }
        return PRMarginNotesLayout(spacing: 10) {
            laneHeader(entries, p: p)
                .layoutValue(key: PRNoteDesiredTop.self, value: 0)

            if visible.isEmpty {
                Text(entries.isEmpty ? "No notes on this file yet. Hover a line and click + to comment." : "Nothing here for this filter.")
                    .font(.system(size: 12))
                    .foregroundStyle(p.tertiaryText)
                    .fixedSize(horizontal: false, vertical: true)
            }

            ForEach(visible) { entry in
                noteCard(entry, p: p)
                    .layoutValue(key: PRNoteDesiredTop.self, value: noteAnchors[entry.anchor].map { Double(max(0, $0 - 6)) })
            }
        }
        .padding(.horizontal, 12)
        .padding(.bottom, 12)
    }

    private func laneHeader(_ entries: [NoteEntry], p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("NOTES ON THIS FILE")
                .font(.system(size: 10.5, weight: .bold))
                .tracking(0.6)
                .foregroundStyle(p.tertiaryText)
            HStack(spacing: 6) {
                ForEach(NoteFilter.allCases) { filter in
                    let count = entries.filter { $0.matches(filter) }.count
                    if filter == .all || count > 0 {
                        let on = noteFilter == filter
                        Button {
                            noteFilter = filter
                        } label: {
                            Text("\(filter.label) \(count)")
                                .font(.system(size: 11.5, weight: .semibold))
                                .foregroundStyle(on ? p.accent : p.secondaryText)
                                .padding(.horizontal, 9)
                                .padding(.vertical, 3)
                                .background(on ? p.accent.opacity(0.18) : Color.clear, in: Capsule())
                                .overlay(Capsule().stroke(on ? Color.clear : p.border))
                        }
                        .buttonStyle(.plain)
                        .accessibilityAddTraits(on ? .isSelected : [])
                    }
                }
            }
        }
        .padding(.top, 12)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder
    private func noteCard(_ entry: NoteEntry, p: NativePalette) -> some View {
        switch entry.kind {
        case .suggestion(let suggestion): suggestionCard(suggestion, p: p)
        case .draft(let comment): draftCommentCard(comment, p: p)
        case .thread(let thread): githubThreadCard(thread, p: p)
        }
    }

    private func inlineNotes(bucket: PRLineAnnotationBucket, composer: ComposerTarget?, p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            ForEach(bucket.suggestions) { suggestionCard($0, p: p) }
            ForEach(bucket.draftComments) { draftCommentCard($0, p: p) }
            ForEach(bucket.threads) { githubThreadCard($0, p: p) }
            if let composer {
                newCommentComposer(line: composer.line, side: composer.side, p: p)
            }
        }
        .frame(maxWidth: 720, alignment: .leading)
        .padding(.leading, 88)
        .padding(.trailing, 16)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(sunken.opacity(0.65))
    }

    private func lineLabel(line: Int, side: String) -> String {
        side.uppercased() == "LEFT" ? "old L\(line)" : "L\(line)"
    }

    /// The card shell every note shares: a coloured bar on the left, then its content.
    private func noteShell<Content: View>(accent: Color, p: NativePalette, @ViewBuilder content: () -> Content) -> some View {
        HStack(alignment: .top, spacing: 0) {
            Rectangle().fill(accent).frame(width: 3)
            VStack(alignment: .leading, spacing: 8) { content() }
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .background(p.surface, in: RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).stroke(p.border))
        .clipShape(RoundedRectangle(cornerRadius: 9))
    }

    // MARK: AI suggestion

    private func suggestionCard(_ suggestion: PRReviewCommentRecord, p: NativePalette) -> some View {
        let angle = PRWorkbenchLogic.angleMeta(suggestion.angle)
        let severity = PRWorkbenchLogic.severityMeta(suggestion.severity)
        let collapsed = collapsedSuggestionIds.contains(suggestion.id)
        let editing = promotingSuggestionId == suggestion.id
        let busy = busyIds.contains(suggestion.id)

        return noteShell(accent: p.accent, p: p) {
            Button {
                if collapsed { collapsedSuggestionIds.remove(suggestion.id) } else { collapsedSuggestionIds.insert(suggestion.id) }
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: "sparkles")
                    Text("AI note").fontWeight(.bold)
                    Text("\(angle.shortLabel) \u{00B7} \(severity.label)")
                        .fontWeight(.semibold)
                        .foregroundStyle(colorForTone(severity.tone, p: p))
                    Spacer(minLength: 4)
                    if busy { ProgressView().controlSize(.mini) }
                    Text(lineLabel(line: suggestion.line, side: suggestion.side))
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                }
                .font(.system(size: 11.5))
                .foregroundStyle(p.accent)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("AI note, \(angle.label), \(severity.label), line \(suggestion.line)")

            if !collapsed {
                if editing {
                    TextEditor(text: $promotingSuggestionText)
                        .font(.system(size: 12.5))
                        .frame(minHeight: 68, maxHeight: 140)
                        .padding(4)
                        .background(p.background, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.accent.opacity(0.6)))
                    HStack(spacing: 8) {
                        Spacer()
                        Button("Cancel") {
                            promotingSuggestionId = nil
                            promotingSuggestionText = ""
                        }
                        .buttonStyle(.vesper(.outline))
                        .controlSize(.small)
                        Button("Save & keep") {
                            let body = promotingSuggestionText.trimmingCharacters(in: .whitespacesAndNewlines)
                            Task {
                                busyIds.insert(suggestion.id)
                                let ok = await actions.onPromoteSuggestion(suggestion.id, body)
                                busyIds.remove(suggestion.id)
                                if ok {
                                    promotingSuggestionId = nil
                                    promotingSuggestionText = ""
                                }
                            }
                        }
                        .buttonStyle(.vesper(.primary))
                        .controlSize(.small)
                        .disabled(busy || promotingSuggestionText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                } else {
                    Text(suggestion.body)
                        .font(.system(size: 12.5))
                        .foregroundStyle(p.text)
                        .fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)

                    HStack(spacing: 6) {
                        Button("Keep as comment") {
                            Task {
                                busyIds.insert(suggestion.id)
                                _ = await actions.onPromoteSuggestion(suggestion.id, "")
                                busyIds.remove(suggestion.id)
                            }
                        }
                        .buttonStyle(.vesper(.primary))
                        .controlSize(.small)
                        .help("Stage it as a comment in your review")

                        Button("Edit") {
                            promotingSuggestionId = suggestion.id
                            promotingSuggestionText = suggestion.body
                        }
                        .buttonStyle(.vesper(.outline))
                        .controlSize(.small)

                        Spacer(minLength: 4)

                        Button("Dismiss") {
                            Task {
                                busyIds.insert(suggestion.id)
                                _ = await actions.onDismissSuggestion(suggestion.id)
                                busyIds.remove(suggestion.id)
                            }
                        }
                        .buttonStyle(.borderless)
                        .font(.system(size: 11.5))
                        .foregroundStyle(p.tertiaryText)
                    }
                    .disabled(busy)
                }
            }
        }
    }

    // MARK: Draft comment

    private func draftCommentCard(_ comment: PRReviewCommentRecord, p: NativePalette) -> some View {
        let editing = editingCommentId == comment.id
        let busy = busyIds.contains(comment.id)
        let human = theme.swiftUIColor("pill-human-fg", fallback: .orange)
        let title: String = {
            if comment.source == "persona" { return "Persona draft" }
            if comment.status == "promoted" { return "Kept AI note" }
            return "Your draft"
        }()

        return noteShell(accent: human, p: p) {
            HStack(spacing: 6) {
                Text(title)
                    .font(.system(size: 11.5, weight: .bold))
                    .foregroundStyle(human)
                Spacer(minLength: 4)
                if busy {
                    ProgressView().controlSize(.mini)
                } else if !editing {
                    Button("Edit") {
                        editingCommentId = comment.id
                        editingCommentText = comment.body
                    }
                    .buttonStyle(.borderless)
                    .font(.system(size: 11.5))
                    .foregroundStyle(p.secondaryText)
                    Button {
                        Task {
                            busyIds.insert(comment.id)
                            _ = await actions.onDeleteComment(comment.id)
                            busyIds.remove(comment.id)
                        }
                    } label: {
                        Image(systemName: "trash")
                            .font(.system(size: 11))
                            .foregroundStyle(p.tertiaryText)
                    }
                    .buttonStyle(.plain)
                    .help("Delete this draft comment")
                    .accessibilityLabel("Delete this draft comment")
                }
                Text(lineLabel(line: comment.line, side: comment.side))
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
            }

            if editing {
                TextEditor(text: $editingCommentText)
                    .font(.system(size: 12.5))
                    .frame(minHeight: 60, maxHeight: 130)
                    .padding(4)
                    .background(p.background, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.accent.opacity(0.6)))
                HStack(spacing: 8) {
                    Spacer()
                    Button("Cancel") {
                        editingCommentId = nil
                        editingCommentText = ""
                    }
                    .buttonStyle(.vesper(.outline))
                    .controlSize(.small)
                    Button("Save") {
                        let trimmed = editingCommentText.trimmingCharacters(in: .whitespacesAndNewlines)
                        guard !trimmed.isEmpty else { return }
                        Task {
                            busyIds.insert(comment.id)
                            let ok = await actions.onUpdateComment(comment.id, trimmed)
                            busyIds.remove(comment.id)
                            if ok {
                                editingCommentId = nil
                                editingCommentText = ""
                            }
                        }
                    }
                    .buttonStyle(.vesper(.primary))
                    .controlSize(.small)
                    .disabled(busy || editingCommentText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            } else {
                Text(comment.body)
                    .font(.system(size: 12.5))
                    .foregroundStyle(p.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
            }
        }
    }

    // MARK: GitHub thread

    private func githubThreadCard(_ thread: PRReviewThreadItem, p: NativePalette) -> some View {
        let expanded = !thread.resolved || expandedResolvedThreadIds.contains(thread.id)
        let replying = replyingThreadId == thread.id
        let busy = busyIds.contains(thread.id)
        let rootAuthor = thread.comments.first?.authorLogin ?? "reviewer"
        let rootTime = thread.comments.first?.createdAt ?? ""
        let info = theme.swiftUIColor("pill-review-fg", fallback: .blue)

        return noteShell(accent: thread.resolved ? p.border : info, p: p) {
            Button {
                guard thread.resolved else { return }
                if expandedResolvedThreadIds.contains(thread.id) {
                    expandedResolvedThreadIds.remove(thread.id)
                } else {
                    expandedResolvedThreadIds.insert(thread.id)
                }
            } label: {
                HStack(spacing: 6) {
                    Text(String(rootAuthor.prefix(1)).uppercased())
                        .font(.system(size: 10, weight: .bold))
                        .foregroundStyle(info)
                        .frame(width: 18, height: 18)
                        .background(info.opacity(0.22), in: Circle())
                    Text(rootAuthor)
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(p.text)
                    if !rootTime.isEmpty {
                        Text(APIDate.waited(rootTime))
                            .font(.system(size: 11))
                            .foregroundStyle(p.tertiaryText)
                    }
                    if thread.resolved {
                        Text("Resolved").font(.system(size: 11, weight: .semibold)).foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                    }
                    if thread.outdated {
                        Text("Outdated").font(.system(size: 11, weight: .semibold)).foregroundStyle(p.tertiaryText)
                    }
                    Spacer(minLength: 4)
                    if busy { ProgressView().controlSize(.mini) }
                    Text(lineLabel(line: thread.line, side: thread.side))
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

            if expanded {
                ForEach(Array(thread.comments.enumerated()), id: \.element.id) { index, comment in
                    VStack(alignment: .leading, spacing: 2) {
                        if index > 0 {
                            HStack(spacing: 6) {
                                Text(comment.authorLogin)
                                    .font(.system(size: 11.5, weight: .semibold))
                                    .foregroundStyle(p.secondaryText)
                                if !comment.createdAt.isEmpty {
                                    Text(APIDate.waited(comment.createdAt))
                                        .font(.system(size: 11))
                                        .foregroundStyle(p.tertiaryText)
                                }
                            }
                        }
                        Text(comment.body)
                            .font(.system(size: 12.5))
                            .foregroundStyle(p.text)
                            .fixedSize(horizontal: false, vertical: true)
                            .textSelection(.enabled)
                    }
                }

                if replying {
                    TextField("Write a reply on GitHub\u{2026}", text: $replyText, axis: .vertical)
                        .textFieldStyle(.roundedBorder)
                        .font(.system(size: 12.5))
                        .lineLimit(2...5)
                    HStack(spacing: 8) {
                        Spacer()
                        Button("Cancel") {
                            replyingThreadId = nil
                            replyText = ""
                        }
                        .buttonStyle(.vesper(.outline))
                        .controlSize(.small)
                        Button("Post reply") {
                            let trimmed = replyText.trimmingCharacters(in: .whitespacesAndNewlines)
                            guard !trimmed.isEmpty, thread.rootId > 0 else { return }
                            Task {
                                busyIds.insert(thread.id)
                                let ok = await actions.onReplyThread(thread.rootId, trimmed)
                                busyIds.remove(thread.id)
                                if ok {
                                    replyingThreadId = nil
                                    replyText = ""
                                }
                            }
                        }
                        .buttonStyle(.vesper(.primary))
                        .controlSize(.small)
                        .disabled(busy || replyText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                } else {
                    HStack(spacing: 6) {
                        if thread.rootId > 0 {
                            Button("Reply") {
                                replyingThreadId = thread.id
                                replyText = ""
                            }
                            .buttonStyle(.vesper(.primary))
                            .controlSize(.small)
                        }
                        if !thread.threadNodeId.isEmpty {
                            Button(thread.resolved ? "Unresolve" : "Resolve") {
                                Task {
                                    busyIds.insert(thread.id)
                                    _ = await actions.onResolveThread(thread.threadNodeId, !thread.resolved)
                                    busyIds.remove(thread.id)
                                }
                            }
                            .buttonStyle(.vesper(.outline))
                            .controlSize(.small)
                        }
                    }
                    .disabled(busy)
                }
            }
        }
    }

    // MARK: New comment

    private func newCommentComposer(line: Int, side: String, p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("New comment on \(ChatCodeReviewLogic.baseName(file.filename)):\(line)\(side == "LEFT" ? " (removed line)" : "")")
                .font(.system(size: 11.5, weight: .semibold))
                .foregroundStyle(p.secondaryText)

            TextField("Leave a review comment\u{2026}", text: $composerText, axis: .vertical)
                .textFieldStyle(.roundedBorder)
                .font(.system(size: 12.5))
                .lineLimit(2...6)

            HStack(spacing: 8) {
                Spacer()
                Button("Cancel") {
                    composerTarget = nil
                    composerText = ""
                }
                .buttonStyle(.vesper(.outline))
                .controlSize(.small)
                .disabled(submittingComposer)
                .keyboardShortcut(.cancelAction)

                Button(submittingComposer ? "Saving\u{2026}" : "Add draft comment") {
                    let trimmed = composerText.trimmingCharacters(in: .whitespacesAndNewlines)
                    guard !trimmed.isEmpty else { return }
                    Task {
                        submittingComposer = true
                        let ok = await actions.onAddComment(file.filename, line, side, trimmed)
                        submittingComposer = false
                        if ok {
                            composerTarget = nil
                            composerText = ""
                        }
                    }
                }
                .buttonStyle(.vesper(.primary))
                .controlSize(.small)
                .disabled(submittingComposer || composerText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(10)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).stroke(p.accent.opacity(0.6)))
    }

    // MARK: Notes outside the diff

    private func orphanAnnotations(
        _ annotationsByLine: [Int: PRLineAnnotationBucket],
        hunks: [RunFilesLogic.DiffHunk],
        expandedRows: [RunFilesLogic.DiffRow] = []
    ) -> [(line: Int, bucket: PRLineAnnotationBucket)] {
        var rendered = Set<String>()
        for hunk in hunks {
            for row in hunk.rows where row.kind != .hunk && row.kind != .meta {
                if let old = row.oldLine, row.kind != .addition { rendered.insert(PRDiffReadingLogic.anchorKey(side: "LEFT", line: old)) }
                if let new = row.newLine { rendered.insert(PRDiffReadingLogic.anchorKey(side: "RIGHT", line: new)) }
            }
        }
        for row in expandedRows {
            if let old = row.oldLine { rendered.insert(PRDiffReadingLogic.anchorKey(side: "LEFT", line: old)) }
            if let new = row.newLine { rendered.insert(PRDiffReadingLogic.anchorKey(side: "RIGHT", line: new)) }
        }
        var result: [(line: Int, bucket: PRLineAnnotationBucket)] = []
        for line in annotationsByLine.keys.sorted() {
            guard let full = annotationsByLine[line] else { continue }
            func outside(_ side: String) -> Bool { !rendered.contains(PRDiffReadingLogic.anchorKey(side: side, line: line)) }
            let orphan = PRLineAnnotationBucket(
                suggestions: full.suggestions.filter { outside($0.side) },
                draftComments: full.draftComments.filter { outside($0.side) },
                threads: full.threads.filter { outside($0.side) }
            )
            if !orphan.isEmpty { result.append((line: line, bucket: orphan)) }
        }
        return result
    }

    private func orphanAnnotationsSection(_ buckets: [(line: Int, bucket: PRLineAnnotationBucket)], p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Notes on lines outside this diff")
                .font(.system(size: 11.5, weight: .semibold))
                .foregroundStyle(p.secondaryText)
            ForEach(buckets, id: \.line) { entry in
                ForEach(entry.bucket.suggestions) { suggestionCard($0, p: p) }
                ForEach(entry.bucket.draftComments) { draftCommentCard($0, p: p) }
                ForEach(entry.bucket.threads) { githubThreadCard($0, p: p) }
            }
        }
        .frame(maxWidth: 720, alignment: .leading)
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(sunken)
    }

    // MARK: - Syntax highlighting

    private func highlightPatch(key: String) async {
        if highlightedKey == key && !highlightedLines.isEmpty { return }
        highlightedKey = key
        highlightedLines = [:]
        guard let language = RunFilesLogic.language(forPath: file.filename) else { return }

        let hunks = parseCache.parse(key: key, patch: file.patch).hunks
        var collected: [String: [[CodeToken]]] = [:]
        var pending = 0
        for hunk in hunks {
            guard !Task.isCancelled else { return }
            let code = hunk.rows
                .filter { $0.kind != .hunk && $0.kind != .meta }
                .map(\.text)
                .joined(separator: "\n")
            if let tokens = await CodeHighlighter.shared.highlight(code, language: language) {
                guard !Task.isCancelled else { return }
                collected["hunk:\(hunk.id)"] = tokens
                pending += 1
                if pending >= 6 {
                    highlightedLines = collected
                    pending = 0
                }
            }
        }
        guard !Task.isCancelled else { return }
        highlightedLines = collected
    }

    private func colorForTone(_ tone: String, p: NativePalette) -> Color {
        switch tone {
        case "blocked": theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        case "human": theme.swiftUIColor("pill-human-fg", fallback: .orange)
        case "review": theme.swiftUIColor("pill-review-fg", fallback: .blue)
        case "done": theme.swiftUIColor("state-done", fallback: .green)
        default: p.secondaryText
        }
    }
}

/// One diff row that tracks its own hover. Scrolling slides rows under a still pointer, firing
/// hover on each one it crosses; kept here, that redraws the row rather than the whole file.
private struct PRDiffHoverRow<Content: View>: View {
    @ViewBuilder var content: (_ hovered: Bool) -> Content
    @State private var hovered = false

    var body: some View {
        content(hovered)
            .onHover { hovered = $0 }
    }
}

/// Where each annotated row sits in the diff, by `PRDiffReadingLogic.anchorKey`.
struct PRNoteAnchorKey: PreferenceKey {
    static let defaultValue: [String: CGFloat] = [:]
    static func reduce(value: inout [String: CGFloat], nextValue: () -> [String: CGFloat]) {
        value.merge(nextValue()) { first, _ in first }
    }
}

/// How far down the lane a note wants to sit: beside its line, or nil to follow the note above.
struct PRNoteDesiredTop: LayoutValueKey {
    static let defaultValue: Double? = nil
}

/// Stacks the notes lane: each note beside its line, pushed down only as far as it takes not
/// to overlap the note above (`PRDiffReadingLogic.stackNotes`).
struct PRMarginNotesLayout: Layout {
    var spacing: Double = 10

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let width = proposal.width ?? PRDiffReadingLogic.notesLaneWidth
        let (tops, heights) = stack(subviews, width: width)
        return CGSize(width: width, height: (tops.last ?? 0) + (heights.last ?? 0))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let (tops, _) = stack(subviews, width: bounds.width)
        for (index, subview) in subviews.enumerated() {
            subview.place(
                at: CGPoint(x: bounds.minX, y: bounds.minY + tops[index]),
                anchor: .topLeading,
                proposal: ProposedViewSize(width: bounds.width, height: nil)
            )
        }
    }

    private func stack(_ subviews: Subviews, width: CGFloat) -> (tops: [Double], heights: [Double]) {
        let heights = subviews.map { Double($0.sizeThatFits(ProposedViewSize(width: width, height: nil)).height) }
        let desired = subviews.map { $0[PRNoteDesiredTop.self] }
        return (PRDiffReadingLogic.stackNotes(desired: desired, heights: heights, spacing: spacing), heights)
    }
}

/// Lays its one child out at its natural width or `minWidth`, whichever is wider, so rows in
/// a sideways-scrolling diff fill the visible column instead of stopping where their text does.
struct PRFillWidthLayout: Layout {
    var minWidth: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let child = subviews.first else { return .zero }
        let width = max(child.sizeThatFits(.unspecified).width, minWidth)
        let size = child.sizeThatFits(ProposedViewSize(width: width, height: proposal.height))
        return CGSize(width: width, height: size.height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews.first?.place(
            at: bounds.origin,
            anchor: .topLeading,
            proposal: ProposedViewSize(width: bounds.width, height: bounds.height)
        )
    }
}
