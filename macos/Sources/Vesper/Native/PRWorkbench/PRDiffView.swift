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
}

/// High-craft native SwiftUI syntax-highlighted unified diff viewer for a single `PRFile`.
/// Renders collapsible AI pre-review suggestions, editable draft/promoted comments, and
/// interactive GitHub review threads directly beneath their target diff lines.
struct PRDiffView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let file: PRFile
    let comments: [PRReviewCommentRecord]
    let threads: [PRReviewThreadItem]
    let focusedLine: Int?
    let actions: PRDiffActions

    @State private var isCollapsed = false
    @State private var hoveredRowId: String?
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

    @State private var highlightedKey = ""
    @State private var highlightedLines: [String: [[CodeToken]]] = [:]
    @State private var parseCache = ParsedPatchCache()

    private struct ComposerTarget: Equatable {
        var line: Int
        var side: String
    }

    @MainActor
    private final class ParsedPatchCache {
        private var key = ""
        private var hunks: [RunFilesLogic.DiffHunk] = []
        private var items: [ChatCodeReviewLogic.DiffDisplayItem] = []

        func parse(key: String, patch: String) -> (hunks: [RunFilesLogic.DiffHunk], items: [ChatCodeReviewLogic.DiffDisplayItem]) {
            if self.key != key {
                self.key = key
                self.hunks = RunFilesLogic.parseHunks(patch)
                self.items = ChatCodeReviewLogic.flattenHunks(hunks)
            }
            return (hunks, items)
        }
    }

    var body: some View {
        let p = theme.palette
        let palette = CodePalette(theme: theme)
        let annotationsByLine = PRWorkbenchLogic.inlineAnnotations(
            for: file.filename,
            draftComments: comments,
            ghThreads: threads
        )
        let counts = PRWorkbenchLogic.fileAnnotationCounts(
            for: file.filename,
            comments: comments,
            threads: threads
        )
        let patchKey = "\(file.filename):\(ChatCodeReviewLogic.contentFingerprint(file.patch))"
        let activeHighlights = highlightedKey == patchKey ? highlightedLines : [:]

        VStack(alignment: .leading, spacing: 0) {
            fileHeader(counts: counts, p: p)

            if !isCollapsed {
                Divider().overlay(p.border)

                if file.patch.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    emptyPatchBody(p: p)
                } else {
                    let parsed = parseCache.parse(key: patchKey, patch: file.patch)
                    let renderedLines = collectRenderedLineSides(items: parsed.items)
                    let orphanAnnotations = collectOrphanAnnotations(
                        annotationsByLine: annotationsByLine,
                        rendered: renderedLines
                    )

                    ScrollView(.horizontal, showsIndicators: true) {
                        LazyVStack(alignment: .leading, spacing: 0) {
                            ForEach(parsed.items) { item in
                                switch item {
                                case .hunkHeader(_, let header):
                                    Text(header)
                                        .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                                        .foregroundStyle(p.tertiaryText)
                                        .padding(.horizontal, 12)
                                        .padding(.vertical, 5)
                                        .frame(maxWidth: .infinity, alignment: .leading)
                                        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface))

                                case .row(let hunkId, let row, let tokenIndex):
                                    let tokenLines = activeHighlights["hunk:\(hunkId)"]
                                    let tokens = tokenIndex.flatMap { idx in
                                        tokenLines.flatMap { idx < $0.count ? $0[idx] : nil }
                                    }
                                    diffLineSection(
                                        hunkId: hunkId,
                                        row: row,
                                        tokens: tokens,
                                        annotationsByLine: annotationsByLine,
                                        palette: palette,
                                        p: p
                                    )
                                }
                            }

                            if !orphanAnnotations.isEmpty {
                                orphanAnnotationsSection(orphanAnnotations, p: p)
                            }
                        }
                        .textSelection(.enabled)
                        .frame(minWidth: 680, alignment: .leading)
                    }
                    .task(id: patchKey) {
                        await highlightPatch(key: patchKey)
                    }
                }
            }
        }
        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
        .clipShape(RoundedRectangle(cornerRadius: 10))
    }

    // MARK: - File Header

    private func fileHeader(
        counts: (suggestions: Int, drafts: Int, unresolvedThreads: Int),
        p: NativePalette
    ) -> some View {
        HStack(spacing: 8) {
            Button {
                withAnimation(.easeInOut(duration: 0.14)) {
                    isCollapsed.toggle()
                }
            } label: {
                Image(systemName: isCollapsed ? "chevron.right" : "chevron.down")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(p.secondaryText)
                    .frame(width: 16, height: 16)
            }
            .buttonStyle(.plain)

            TonePill(label: statusLabel(file.status), tone: statusTone(file.status))

            Text(file.filename)
                .font(.system(size: 12, weight: .semibold, design: .monospaced))
                .foregroundStyle(p.text)
                .lineLimit(1)
                .truncationMode(.middle)

            if !file.previousFilename.isEmpty && file.previousFilename != file.filename {
                Text("\u{2190} \(file.previousFilename)")
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(1)
                    .truncationMode(.head)
            }

            Button {
                context.copyToClipboard(file.filename)
                context.showToast(ToastItemModel(id: "pr.copyPath", title: "Copied file path", tone: .success))
            } label: {
                Image(systemName: "doc.on.doc")
                    .font(.system(size: 11))
                    .foregroundStyle(p.tertiaryText)
            }
            .buttonStyle(.plain)
            .help("Copy path")

            Spacer(minLength: 8)

            if counts.suggestions > 0 {
                HStack(spacing: 3) {
                    Image(systemName: "sparkles")
                        .font(.system(size: 10))
                    Text("\(counts.suggestions)")
                        .font(.system(size: 11, weight: .semibold))
                }
                .foregroundStyle(theme.swiftUIColor("pill-review-fg", fallback: .blue))
                .padding(.horizontal, 6)
                .padding(.vertical, 2)
                .background(
                    theme.swiftUIColor("pill-review-bg", fallback: Color.blue.opacity(0.14)),
                    in: Capsule()
                )
                .help("\(counts.suggestions) AI pre-review suggestion(s)")
            }

            if counts.drafts > 0 {
                HStack(spacing: 3) {
                    Image(systemName: "text.bubble.fill")
                        .font(.system(size: 10))
                    Text("\(counts.drafts)")
                        .font(.system(size: 11, weight: .semibold))
                }
                .foregroundStyle(p.accent)
                .padding(.horizontal, 6)
                .padding(.vertical, 2)
                .background(p.accent.opacity(0.12), in: Capsule())
                .help("\(counts.drafts) staged comment(s)")
            }

            if counts.unresolvedThreads > 0 {
                HStack(spacing: 3) {
                    Image(systemName: "bubble.left.and.bubble.right.fill")
                        .font(.system(size: 10))
                    Text("\(counts.unresolvedThreads)")
                        .font(.system(size: 11, weight: .semibold))
                }
                .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                .padding(.horizontal, 6)
                .padding(.vertical, 2)
                .background(
                    theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.14)),
                    in: Capsule()
                )
                .help("\(counts.unresolvedThreads) unresolved GitHub thread(s)")
            }

            HStack(spacing: 5) {
                if file.additions > 0 {
                    Text("+\(file.additions)")
                        .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                }
                if file.deletions > 0 {
                    Text("-\(file.deletions)")
                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                }
            }
            .font(.system(size: 11, weight: .medium, design: .monospaced))
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface))
    }

    private func emptyPatchBody(p: NativePalette) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "doc.plaintext")
                .foregroundStyle(p.tertiaryText)
            Text(file.status == "renamed" ? "File renamed without content changes." : "Binary file or diff omitted by GitHub.")
                .font(.system(size: 12))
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

    // MARK: - Diff Row & Inline Annotations

    @ViewBuilder
    private func diffLineSection(
        hunkId: Int,
        row: RunFilesLogic.DiffRow,
        tokens: [CodeToken]?,
        annotationsByLine: [Int: PRLineAnnotationBucket],
        palette: CodePalette,
        p: NativePalette
    ) -> some View {
        let side = row.kind == .deletion ? "LEFT" : "RIGHT"
        let lineNumber = side == "LEFT" ? (row.oldLine ?? 0) : (row.newLine ?? row.oldLine ?? 0)
        let rowKey = "\(hunkId):\(row.id)"
        let rawBucket = lineNumber > 0 ? annotationsByLine[lineNumber] : nil
        let bucket = rawBucket?.matching(side: side) ?? PRLineAnnotationBucket()
        let isComposingHere = composerTarget == ComposerTarget(line: lineNumber, side: side) && lineNumber > 0
        let isFocused = focusedLine != nil && lineNumber == focusedLine && side == "RIGHT"

        VStack(alignment: .leading, spacing: 0) {
            diffCodeRow(
                row: row,
                rowKey: rowKey,
                tokens: tokens,
                palette: palette,
                p: p,
                canComment: lineNumber > 0 && row.kind != .meta && row.kind != .hunk,
                hasAnnotations: !bucket.isEmpty,
                isFocused: isFocused
            ) {
                guard lineNumber > 0, row.kind != .meta, row.kind != .hunk else { return }
                composerTarget = ComposerTarget(line: lineNumber, side: side)
                composerText = ""
            }
            .id("line:\(file.filename):\(lineNumber)")

            if !bucket.isEmpty || isComposingHere {
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(bucket.suggestions) { suggestion in
                        suggestionCard(suggestion, p: p)
                    }

                    ForEach(bucket.draftComments) { comment in
                        draftCommentCard(comment, p: p)
                    }

                    ForEach(bucket.threads) { thread in
                        githubThreadCard(thread, p: p)
                    }

                    if isComposingHere {
                        inlineNewCommentComposer(line: lineNumber, side: side, p: p)
                    }
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 8)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(theme.swiftUIColor("surface-sunken", fallback: p.background).opacity(0.65))
            }
        }
    }

    private func diffCodeRow(
        row: RunFilesLogic.DiffRow,
        rowKey: String,
        tokens: [CodeToken]?,
        palette: CodePalette,
        p: NativePalette,
        canComment: Bool,
        hasAnnotations: Bool,
        isFocused: Bool,
        onStartComment: @escaping () -> Void
    ) -> some View {
        let prefix: String
        let bg: Color
        let gutterFg: Color
        switch row.kind {
        case .addition:
            prefix = "+"
            bg = theme.swiftUIColor("state-done", fallback: .green).opacity(0.11)
            gutterFg = theme.swiftUIColor("state-done", fallback: .green)
        case .deletion:
            prefix = "-"
            bg = theme.swiftUIColor("pill-blocked-fg", fallback: .red).opacity(0.11)
            gutterFg = theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        case .meta, .hunk, .context:
            prefix = " "
            bg = Color.clear
            gutterFg = p.tertiaryText
        }

        let isHovered = hoveredRowId == rowKey

        return HStack(alignment: .top, spacing: 0) {
            Group {
                if canComment {
                    Button(action: onStartComment) {
                        Image(systemName: hasAnnotations ? "text.bubble.fill" : "plus.circle.fill")
                            .font(.system(size: 11))
                            .foregroundStyle(hasAnnotations ? p.accent : (isHovered ? p.accent : p.tertiaryText.opacity(0.28)))
                            .frame(width: 24, alignment: .center)
                    }
                    .buttonStyle(.plain)
                    .help("Add inline review comment")
                } else {
                    Color.clear.frame(width: 24)
                }
            }

            Text(row.oldLine.map(String.init) ?? "")
                .frame(width: 38, alignment: .trailing)
                .foregroundStyle(p.tertiaryText)
                .padding(.trailing, 6)

            Text(row.newLine.map(String.init) ?? "")
                .frame(width: 38, alignment: .trailing)
                .foregroundStyle(p.tertiaryText)
                .padding(.trailing, 8)

            Text(prefix)
                .frame(width: 16, alignment: .center)
                .foregroundStyle(gutterFg)

            highlightedText(line: row.text, tokens: tokens, palette: palette)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .font(.system(size: theme.pointSize(.mono), design: .monospaced))
        .padding(.horizontal, 6)
        .padding(.vertical, 2)
        .background(isFocused ? p.accent.opacity(0.16) : bg)
        .overlay(alignment: .leading) {
            if isFocused {
                Rectangle().fill(p.accent).frame(width: 3)
            }
        }
        .onHover { hovering in
            if hovering {
                hoveredRowId = rowKey
            } else if hoveredRowId == rowKey {
                hoveredRowId = nil
            }
        }
    }

    // MARK: - AI Pre-Review Suggestion Card

    private func suggestionCard(_ suggestion: PRReviewCommentRecord, p: NativePalette) -> some View {
        let angle = PRWorkbenchLogic.angleMeta(suggestion.angle)
        let severity = PRWorkbenchLogic.severityMeta(suggestion.severity)
        let isCollapsedCard = collapsedSuggestionIds.contains(suggestion.id)
        let isPromotingEdit = promotingSuggestionId == suggestion.id
        let isBusy = busyIds.contains(suggestion.id)
        let accentColor = colorForTone(severity.tone, p: p)

        return HStack(spacing: 0) {
            Rectangle()
                .fill(accentColor)
                .frame(width: 3)

            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    Button {
                        if isCollapsedCard {
                            collapsedSuggestionIds.remove(suggestion.id)
                        } else {
                            collapsedSuggestionIds.insert(suggestion.id)
                        }
                    } label: {
                        Image(systemName: isCollapsedCard ? "chevron.right" : "chevron.down")
                            .font(.system(size: 10, weight: .semibold))
                            .foregroundStyle(p.secondaryText)
                    }
                    .buttonStyle(.plain)

                    Image(systemName: angle.symbol)
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(colorForTone(angle.tone, p: p))

                    Text(angle.label)
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(p.text)

                    TonePill(label: severity.label, tone: severity.tone)

                    Text("AI Pre-Review · L\(suggestion.line)")
                        .font(.system(size: 10, design: .monospaced))
                        .foregroundStyle(p.tertiaryText)

                    Spacer()

                    if isBusy {
                        ProgressView().controlSize(.small)
                    }
                }

                if !isCollapsedCard {
                    if isPromotingEdit {
                        VStack(alignment: .leading, spacing: 6) {
                            TextEditor(text: $promotingSuggestionText)
                                .font(.system(size: 12))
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

                                Button("Save & Promote") {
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
                                .disabled(isBusy || promotingSuggestionText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                            }
                        }
                    } else {
                        Text(suggestion.body)
                            .font(.system(size: 12))
                            .foregroundStyle(p.text)
                            .fixedSize(horizontal: false, vertical: true)

                        HStack(spacing: 8) {
                            Button {
                                Task {
                                    busyIds.insert(suggestion.id)
                                    _ = await actions.onPromoteSuggestion(suggestion.id, "")
                                    busyIds.remove(suggestion.id)
                                }
                            } label: {
                                Label("Promote to GitHub Comment", systemImage: "arrow.up.circle.fill")
                            }
                            .buttonStyle(.vesper(.primary))
                            .controlSize(.small)
                            .disabled(isBusy)

                            Button {
                                promotingSuggestionId = suggestion.id
                                promotingSuggestionText = suggestion.body
                            } label: {
                                Label("Edit & Promote", systemImage: "pencil")
                            }
                            .buttonStyle(.vesper(.outline))
                            .controlSize(.small)
                            .disabled(isBusy)

                            Spacer()

                            Button {
                                Task {
                                    busyIds.insert(suggestion.id)
                                    _ = await actions.onDismissSuggestion(suggestion.id)
                                    busyIds.remove(suggestion.id)
                                }
                            } label: {
                                Label("Dismiss", systemImage: "xmark")
                            }
                            .buttonStyle(.vesper(.danger))
                            .controlSize(.small)
                            .disabled(isBusy)
                        }
                    }
                }
            }
            .padding(10)
        }
        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(accentColor.opacity(0.35)))
        .clipShape(RoundedRectangle(cornerRadius: 8))
    }

    // MARK: - Draft / Promoted / Persona Inline Comment Card

    private func draftCommentCard(_ comment: PRReviewCommentRecord, p: NativePalette) -> some View {
        let isEditing = editingCommentId == comment.id
        let isBusy = busyIds.contains(comment.id)
        let pillLabel: String = {
            if comment.source == "persona" { return "Persona" }
            if comment.status == "promoted" { return "Promoted" }
            return "Draft"
        }()
        let pillTone: String = {
            if comment.source == "persona" { return "human" }
            if comment.status == "promoted" { return "done" }
            return "review"
        }()

        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Image(systemName: "text.bubble.fill")
                    .font(.system(size: 11))
                    .foregroundStyle(p.accent)
                TonePill(label: pillLabel, tone: pillTone)
                Text("L\(comment.line) (\(comment.side))")
                    .font(.system(size: 10, design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                Spacer()
                if isBusy {
                    ProgressView().controlSize(.small)
                } else if !isEditing {
                    Button("Edit") {
                        editingCommentId = comment.id
                        editingCommentText = comment.body
                    }
                    .buttonStyle(.borderless)
                    .font(.system(size: 11, weight: .medium))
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
                    .help("Delete staged comment")
                }
            }

            if isEditing {
                TextEditor(text: $editingCommentText)
                    .font(.system(size: 12))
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
                    .disabled(isBusy || editingCommentText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            } else {
                Text(comment.body)
                    .font(.system(size: 12))
                    .foregroundStyle(p.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(10)
        .background(p.accent.opacity(0.06), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.accent.opacity(0.3)))
    }

    // MARK: - GitHub Review Thread Card

    private func githubThreadCard(_ thread: PRReviewThreadItem, p: NativePalette) -> some View {
        let isExpanded = !thread.resolved || expandedResolvedThreadIds.contains(thread.id)
        let isReplying = replyingThreadId == thread.id
        let isBusy = busyIds.contains(thread.id)
        let rootAuthor = thread.comments.first?.authorLogin ?? "reviewer"
        let rootTime = thread.comments.first?.createdAt ?? ""

        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Button {
                    if thread.resolved {
                        if expandedResolvedThreadIds.contains(thread.id) {
                            expandedResolvedThreadIds.remove(thread.id)
                        } else {
                            expandedResolvedThreadIds.insert(thread.id)
                        }
                    }
                } label: {
                    HStack(spacing: 6) {
                        if thread.resolved {
                            Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                                .font(.system(size: 10, weight: .semibold))
                                .foregroundStyle(p.tertiaryText)
                        }
                        Image(systemName: "bubble.left.and.bubble.right")
                            .font(.system(size: 11))
                            .foregroundStyle(p.secondaryText)
                        Text("@\(rootAuthor)")
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(p.text)
                        if !rootTime.isEmpty {
                            Text(APIDate.waited(rootTime))
                                .font(.system(size: 10))
                                .foregroundStyle(p.tertiaryText)
                        }
                    }
                }
                .buttonStyle(.plain)

                if thread.resolved {
                    TonePill(label: "Resolved", tone: "done")
                }
                if thread.outdated {
                    TonePill(label: "Outdated", tone: "neutral")
                }

                Spacer()

                if isBusy {
                    ProgressView().controlSize(.small)
                } else {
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
                    if thread.rootId > 0 && !isReplying {
                        Button("Reply") {
                            replyingThreadId = thread.id
                            replyText = ""
                        }
                        .buttonStyle(.vesper(.outline))
                        .controlSize(.small)
                    }
                }
            }

            if isExpanded {
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(thread.comments) { comment in
                        VStack(alignment: .leading, spacing: 3) {
                            HStack(spacing: 6) {
                                Text("@\(comment.authorLogin)")
                                    .font(.system(size: 11, weight: .semibold))
                                    .foregroundStyle(p.secondaryText)
                                if !comment.createdAt.isEmpty {
                                    Text(APIDate.waited(comment.createdAt))
                                        .font(.system(size: 10))
                                        .foregroundStyle(p.tertiaryText)
                                }
                            }
                            Text(comment.body)
                                .font(.system(size: 12))
                                .foregroundStyle(p.text)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                        .padding(.leading, 4)
                    }

                    if isReplying {
                        VStack(alignment: .leading, spacing: 6) {
                            TextField("Write a reply on GitHub\u{2026}", text: $replyText, axis: .vertical)
                                .textFieldStyle(.roundedBorder)
                                .font(.system(size: 12))
                                .lineLimit(2...5)
                            HStack(spacing: 8) {
                                Spacer()
                                Button("Cancel") {
                                    replyingThreadId = nil
                                    replyText = ""
                                }
                                .buttonStyle(.vesper(.outline))
                                .controlSize(.small)

                                Button("Post Reply") {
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
                                .disabled(isBusy || replyText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                            }
                        }
                        .padding(.top, 4)
                    }
                }
            }
        }
        .padding(10)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
    }

    // MARK: - Inline New Comment Composer

    private func inlineNewCommentComposer(line: Int, side: String, p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("New review comment on \(ChatCodeReviewLogic.baseName(file.filename)):\(line)\(side == "LEFT" ? " (removed)" : "")")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(p.secondaryText)
                Spacer()
            }

            TextField("Leave an inline review comment\u{2026}", text: $composerText, axis: .vertical)
                .textFieldStyle(.roundedBorder)
                .font(.system(size: 12))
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

                Button(submittingComposer ? "Saving\u{2026}" : "Add Draft Comment") {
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
        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.accent.opacity(0.6)))
    }

    // MARK: - Orphan / Out-of-Hunk Annotations

    private func orphanAnnotationsSection(_ buckets: [(line: Int, bucket: PRLineAnnotationBucket)], p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Annotations outside visible hunks")
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(p.secondaryText)
            ForEach(buckets, id: \.line) { entry in
                ForEach(entry.bucket.suggestions) { suggestion in
                    suggestionCard(suggestion, p: p)
                }
                ForEach(entry.bucket.draftComments) { comment in
                    draftCommentCard(comment, p: p)
                }
                ForEach(entry.bucket.threads) { thread in
                    githubThreadCard(thread, p: p)
                }
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.background))
    }

    private func collectRenderedLineSides(items: [ChatCodeReviewLogic.DiffDisplayItem]) -> Set<String> {
        var out = Set<String>()
        for item in items {
            if case .row(_, let row, _) = item {
                let side = row.kind == .deletion ? "LEFT" : "RIGHT"
                let line = side == "LEFT" ? (row.oldLine ?? 0) : (row.newLine ?? row.oldLine ?? 0)
                if line > 0 {
                    out.insert("\(side):\(line)")
                }
            }
        }
        return out
    }

    private func collectOrphanAnnotations(
        annotationsByLine: [Int: PRLineAnnotationBucket],
        rendered: Set<String>
    ) -> [(line: Int, bucket: PRLineAnnotationBucket)] {
        var result: [(line: Int, bucket: PRLineAnnotationBucket)] = []
        for line in annotationsByLine.keys.sorted() {
            guard let full = annotationsByLine[line] else { continue }
            var orphan = PRLineAnnotationBucket()
            for s in full.suggestions {
                let side = s.side.isEmpty ? "RIGHT" : s.side.uppercased()
                if !rendered.contains("\(side):\(line)") { orphan.suggestions.append(s) }
            }
            for c in full.draftComments {
                let side = c.side.isEmpty ? "RIGHT" : c.side.uppercased()
                if !rendered.contains("\(side):\(line)") { orphan.draftComments.append(c) }
            }
            for t in full.threads {
                let side = t.side.isEmpty ? "RIGHT" : t.side.uppercased()
                if !rendered.contains("\(side):\(line)") { orphan.threads.append(t) }
            }
            if !orphan.isEmpty {
                result.append((line: line, bucket: orphan))
            }
        }
        return result
    }

    // MARK: - Syntax Highlighting

    private func highlightedText(line: String, tokens: [CodeToken]?, palette: CodePalette) -> Text {
        guard let tokens, !tokens.isEmpty else {
            return Text(line.isEmpty ? " " : line)
                .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                .foregroundStyle(theme.palette.text)
        }
        var attributed = AttributedString()
        for token in tokens {
            var part = AttributedString(token.content)
            let rawHex = theme.mode == .dark ? token.dark : token.light
            let mappedHex = palette.color(for: rawHex)
            if let rgba = RGBA(hex: mappedHex) {
                part.foregroundColor = Color(.sRGB, red: rgba.red, green: rgba.green, blue: rgba.blue, opacity: rgba.alpha)
            } else {
                part.foregroundColor = theme.palette.text
            }
            attributed.append(part)
        }
        return Text(attributed)
            .font(.system(size: theme.pointSize(.mono), design: .monospaced))
    }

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

    // MARK: - Styling Helpers

    private func statusLabel(_ status: String) -> String {
        switch status.lowercased() {
        case "added": "Added"
        case "removed": "Deleted"
        case "renamed": "Renamed"
        case "copied": "Copied"
        default: "Modified"
        }
    }

    private func statusTone(_ status: String) -> String {
        switch status.lowercased() {
        case "added": "done"
        case "removed": "blocked"
        case "renamed": "review"
        default: "neutral"
        }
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
