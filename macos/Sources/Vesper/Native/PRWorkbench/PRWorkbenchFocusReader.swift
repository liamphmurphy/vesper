import AppKit
import SwiftUI
import VesperCore

/// The focus reader: one changed file at a time, in the guide's riskiest-first order, with why the
/// guide flagged it above the diff, what's up next below it, and the keys to move through it.
extension PRWorkbenchScreen {
    var diffMode: PRDiffView.Mode {
        PRDiffView.Mode(rawValue: diffModeRaw) ?? .unified
    }

    /// The file the reader shows: the one picked, else the first that needs reading.
    func readerPath(_ files: [PRFile], guide: PRReviewGuide?) -> String? {
        let order = PRGuideLogic.readingOrder(files, guide: guide).map(\.filename)
        if let selectedFilePath, order.contains(selectedFilePath) { return selectedFilePath }
        return PRDiffReadingLogic.startingPath(order, guide: guide)
    }

    // MARK: - Header actions

    @ViewBuilder
    func headerActions(target: PRTarget, pr: PRDetail, envelope: PRDetailEnvelope, p: NativePalette) -> some View {
        let active = envelope.activeReview
        let suggestionCount = active.comments.filter { $0.status == "suggested" }.count

        Button {
            openPanel = .preReview
        } label: {
            HStack(spacing: 5) {
                if runningPreReview {
                    ProgressView().controlSize(.small)
                } else {
                    Image(systemName: "sparkles")
                }
                Text(runningPreReview ? "Pre-reviewing\u{2026}" : suggestionCount > 0 ? "Pre-review \u{00B7} \(suggestionCount)" : "Pre-review")
            }
        }
        .buttonStyle(.vesper(.outline))
        .controlSize(.small)
        .help("Run the 4-angle AI pre-review and work through its notes")
        .popover(isPresented: panelBinding(.preReview), arrowEdge: .bottom) {
            panelPopover { preReviewPanel(target: target, active: active, p: p) }
        }

        let checks = checksStatus(pr)
        Button {
            openPanel = .checks
        } label: {
            Label(checks.label, systemImage: checks.symbol)
                .foregroundStyle(theme.swiftUIColor("pill-\(checks.tone)-fg", fallback: p.secondaryText))
        }
        .buttonStyle(.vesper(.outline))
        .controlSize(.small)
        .help("CI checks, their logs, and the Fix CI / Review loop")
        .popover(isPresented: panelBinding(.checks), arrowEdge: .bottom) {
            panelPopover { checksPanel(target: target, pr: pr, linked: envelope.linkedPushRequest, p: p) }
        }

        if !pr.url.isEmpty {
            Button {
                context.openExternal(pr.url, bypassPRWorkbench: true)
            } label: {
                Label("GitHub", systemImage: "arrow.up.right.square")
            }
            .buttonStyle(.vesper(.outline))
            .controlSize(.small)
        }

        Button("Submit review\u{2026}") {
            openPanel = .review
        }
        .buttonStyle(.vesper(.primary))
        .controlSize(.small)
        .popover(isPresented: panelBinding(.review), arrowEdge: .bottom) {
            panelPopover { reviewPanel(target: target, pr: pr, active: active, p: p) }
        }
    }

    private func panelBinding(_ panel: Panel) -> Binding<Bool> {
        Binding(
            get: { openPanel == panel },
            set: { isOpen in
                if isOpen {
                    openPanel = panel
                } else if openPanel == panel {
                    openPanel = nil
                }
            }
        )
    }

    private func panelPopover<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        ScrollView {
            content()
                .padding(14)
        }
        .frame(width: 400)
        .frame(minHeight: 200, maxHeight: 600)
    }

    private func checksStatus(_ pr: PRDetail) -> (label: String, symbol: String, tone: String) {
        let failing = pr.checkRuns.filter { $0.status == "completed" && PRWorkbenchLogic.isCheckFailure($0.conclusion) }.count
        let running = pr.checkRuns.filter { $0.status != "completed" }.count
        if failing > 0 { return ("\(failing) failing", "xmark.octagon.fill", "blocked") }
        if running > 0 { return ("\(running) running", "clock", "review") }
        if pr.checkRuns.isEmpty { return ("Checks", "checklist", "neutral") }
        return ("Checks pass", "checkmark.circle.fill", "done")
    }

    // MARK: - Reader

    @ViewBuilder
    func focusReader(
        target: PRTarget,
        pr: PRDetail,
        active: PRActiveReviewState,
        guide: PRReviewGuide?,
        p: NativePalette
    ) -> some View {
        let order = PRGuideLogic.readingOrder(pr.files, guide: guide)
        let paths = order.map(\.filename)
        if let path = readerPath(pr.files, guide: guide), let file = order.first(where: { $0.filename == path }) {
            let guideFile = PRGuideLogic.file(file.filename, in: guide)
            let changes = PRDiffReadingLogic.changeStops(RunFilesLogic.parseHunks(file.patch))
            let position = (paths.firstIndex(of: file.filename) ?? 0) + 1

            VStack(spacing: 0) {
                readerFileHeader(target: target, file: file, guideFile: guideFile, position: position, count: paths.count, paths: paths, p: p)
                Divider().overlay(p.border)

                ScrollViewReader { proxy in
                    ScrollView {
                        VStack(alignment: .leading, spacing: 12) {
                            Color.clear.frame(height: 0).id(Self.readerTopId)
                            whyLookHere(file: file, guideFile: guideFile, guide: guide, p: p)
                            PRDiffView(
                                file: file,
                                comments: active.comments,
                                threads: pr.threads,
                                mode: diffMode,
                                notesInMargin: PRDiffReadingLogic.notesFitInMargin(width: Double(diffAreaWidth) - 32, split: diffMode == .split),
                                focusedAnchor: focusedAnchor(in: file),
                                commentRequest: commentRequest,
                                actions: diffActions(target: target, pr: pr, active: active)
                            )
                            upNext(after: file.filename, order: order, guide: guide, p: p)
                        }
                        .padding(16)
                    }
                    .id(file.filename)
                    .task(id: focusedLocation?.token) {
                        guard let location = focusedLocation, location.path == file.filename else { return }
                        // Let a newly opened file lay out before scrolling into it.
                        try? await Task.sleep(for: .milliseconds(40))
                        guard !Task.isCancelled else { return }
                        withAnimation(.easeInOut(duration: 0.2)) {
                            if location.line > 0 {
                                let anchor = PRDiffReadingLogic.anchorKey(side: location.side, line: location.line)
                                proxy.scrollTo(PRDiffView.scrollId(file.filename, anchor), anchor: .center)
                            } else {
                                proxy.scrollTo(Self.readerTopId, anchor: .top)
                            }
                        }
                    }
                }
                .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { diffAreaWidth = $0 }

                Divider().overlay(p.border)
                keyHints(changes: changes, guide: guide, p: p)
            }
            .focusable()
            .focused($readerFocused)
            .focusEffectDisabled()
            .onKeyPress(phases: .down) { press in
                handleReaderKey(press, target: target, file: file, guideFile: guideFile, paths: paths, changes: changes)
            }
            .onAppear { readerFocused = true }
        } else {
            VStack(spacing: 8) {
                Image(systemName: "doc.text.magnifyingglass")
                    .font(.system(size: 24))
                    .foregroundStyle(p.tertiaryText)
                Text("No changed files returned for this pull request.")
                    .font(.system(size: 13))
                    .foregroundStyle(p.secondaryText)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    static var readerTopId: String { "pr-reader-top" }

    private func focusedAnchor(in file: PRFile) -> String? {
        guard let location = focusedLocation, location.path == file.filename, location.line > 0 else { return nil }
        return PRDiffReadingLogic.anchorKey(side: location.side, line: location.line)
    }

    private func diffActions(target: PRTarget, pr: PRDetail, active: PRActiveReviewState) -> PRDiffActions {
        PRDiffActions(
            onAddComment: { path, line, side, body in
                await addInlineComment(target: target, pr: pr, draftId: active.draft?.id, path: path, line: line, side: side, body: body)
            },
            onUpdateComment: { commentId, body in
                await updateInlineComment(target: target, commentId: commentId, body: body)
            },
            onDeleteComment: { commentId in
                await deleteInlineComment(target: target, commentId: commentId)
            },
            onPromoteSuggestion: { commentId, editedBody in
                await promoteSuggestion(target: target, commentId: commentId, body: editedBody)
            },
            onDismissSuggestion: { commentId in
                await dismissSuggestion(target: target, commentId: commentId)
            },
            onReplyThread: { inReplyToId, body in
                await replyToThread(target: target, inReplyToId: inReplyToId, body: body)
            },
            onResolveThread: { threadNodeId, resolved in
                await resolveThread(target: target, threadNodeId: threadNodeId, resolved: resolved)
            }
        )
    }

    // MARK: File header

    private func readerFileHeader(
        target: PRTarget,
        file: PRFile,
        guideFile: PRGuideFile?,
        position: Int,
        count: Int,
        paths: [String],
        p: NativePalette
    ) -> some View {
        let directory = (file.filename as NSString).deletingLastPathComponent
        let viewed = guideFile?.view == PRGuideLogic.viewViewed
        return HStack(spacing: 10) {
            HStack(spacing: 0) {
                if !directory.isEmpty {
                    Text(directory + "/")
                        .foregroundStyle(p.tertiaryText)
                }
                Text(ChatCodeReviewLogic.baseName(file.filename))
                    .fontWeight(.semibold)
                    .foregroundStyle(p.text)
            }
            .font(.system(size: 13, design: .monospaced))
            .lineLimit(1)
            .truncationMode(.head)
            .layoutPriority(1)

            if let guideFile {
                if guideFile.category == PRGuideLogic.categoryMechanical {
                    TonePill(label: guideFile.mechanicalReason.isEmpty ? "Needs no reading" : guideFile.mechanicalReason, tone: "neutral")
                } else {
                    let tone = PRGuideLogic.levelTone(guideFile.level)
                    HStack(spacing: 5) {
                        Circle()
                            .fill(theme.swiftUIColor("pill-\(tone)-fg", fallback: p.secondaryText))
                            .frame(width: 7, height: 7)
                        Text(PRGuideLogic.levelLabel(guideFile.level))
                            .font(.system(size: 11, weight: .medium))
                            .foregroundStyle(p.secondaryText)
                    }
                }
                if guideFile.view == PRGuideLogic.viewChanged {
                    TonePill(label: "Changed since you viewed it", tone: "human")
                }
            }

            Text("+\(file.additions)")
                .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                .font(.system(size: 11, weight: .medium, design: .monospaced))
            + Text(" \u{2212}\(file.deletions)")
                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                .font(.system(size: 11, weight: .medium, design: .monospaced))

            Spacer(minLength: 8)

            Picker("Diff layout", selection: $diffModeRaw) {
                ForEach(PRDiffView.Mode.allCases) { mode in
                    Text(mode.label).tag(mode.rawValue)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .controlSize(.small)
            .fixedSize()
            .help("Unified or before/after split (S)")

            HStack(spacing: 4) {
                Button {
                    if let previous = PRDiffReadingLogic.adjacentPath(paths, current: file.filename, step: -1) { selectFile(previous) }
                } label: {
                    Image(systemName: "chevron.left")
                }
                .disabled(position <= 1)
                .help("Previous file (P)")
                .accessibilityLabel("Previous file")

                Text("File \(position) of \(count)")
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(p.secondaryText)
                    .fixedSize()

                Button {
                    if let next = PRDiffReadingLogic.adjacentPath(paths, current: file.filename, step: 1) { selectFile(next) }
                } label: {
                    Image(systemName: "chevron.right")
                }
                .disabled(position >= count)
                .help("Next file (N)")
                .accessibilityLabel("Next file")
            }
            .buttonStyle(.borderless)

            if let guideFile {
                Button {
                    Task { await setViewed(target: target, guideFile: guideFile, viewed: !viewed) }
                } label: {
                    Label(viewed ? "Viewed" : "Mark viewed", systemImage: viewed ? "checkmark.circle.fill" : "circle")
                }
                .buttonStyle(.vesper(viewed ? .approveOutline : .outline))
                .controlSize(.small)
                .keyboardShortcut("v", modifiers: [.command, .option])
                .help(viewed ? "Clear the viewed mark (\u{2325}\u{2318}V)" : "Mark viewed and open the next unread file (\u{2325}\u{2318}V)")
                .disabled(markingViewed.contains(file.filename))
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 8)
        .background(p.surface)
    }

    // MARK: Why look here

    @ViewBuilder
    private func whyLookHere(file: PRFile, guideFile: PRGuideFile?, guide: PRReviewGuide?, p: NativePalette) -> some View {
        let stops = guide?.stops.filter { $0.path == file.filename } ?? []
        if let guideFile, guideFile.category == PRGuideLogic.categoryMechanical {
            Label(
                guideFile.mechanicalReason.isEmpty
                    ? "The guide marks this file as needing no reading."
                    : "\(guideFile.mechanicalReason): the guide marks this file as needing no reading.",
                systemImage: "checkmark.seal"
            )
            .font(.system(size: 12))
            .foregroundStyle(p.secondaryText)
            .padding(10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 8))
        } else if !stops.isEmpty {
            VStack(alignment: .leading, spacing: 8) {
                Text("WHY LOOK HERE")
                    .font(.system(size: 10, weight: .semibold))
                    .tracking(0.6)
                    .foregroundStyle(p.tertiaryText)
                ForEach(stops) { stop in
                    whyStopRow(stop, isCurrent: stop.id == currentStopId, p: p)
                }
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 10))
            .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
        }
    }

    private func whyStopRow(_ stop: PRGuideStop, isCurrent: Bool, p: NativePalette) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Button {
                goToStop(stop)
            } label: {
                Text("L\(stop.line)")
                    .font(.system(size: 11, weight: .semibold, design: .monospaced))
                    .foregroundStyle(p.accent)
                    .frame(minWidth: 40, alignment: .leading)
            }
            .buttonStyle(.plain)
            .help("Jump to line \(stop.line)")

            TonePill(label: PRGuideLogic.levelLabel(stop.level), tone: PRGuideLogic.levelTone(stop.level))

            VStack(alignment: .leading, spacing: 3) {
                if !stop.reasons.isEmpty {
                    Text(stop.reasons.joined(separator: " \u{00B7} "))
                        .font(.system(size: 12))
                        .foregroundStyle(isCurrent ? p.text : p.secondaryText)
                        .fixedSize(horizontal: false, vertical: true)
                }
                ForEach(Array(stop.evidence.enumerated()), id: \.offset) { _, evidence in
                    Label(evidence.label, systemImage: PRGuideLogic.evidenceSymbol(evidence.kind))
                        .font(.system(size: 11))
                        .foregroundStyle(theme.swiftUIColor("pill-\(PRGuideLogic.evidenceTone(evidence.kind))-fg", fallback: .secondary))
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
            }
            Spacer(minLength: 0)
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(PRGuideLogic.levelLabel(stop.level)) at line \(stop.line). \(stop.reasons.joined(separator: ", "))")
    }

    // MARK: Up next

    @ViewBuilder
    private func upNext(after path: String, order: [PRFile], guide: PRReviewGuide?, p: NativePalette) -> some View {
        let next = PRDiffReadingLogic.adjacentPath(order.map(\.filename), current: path, step: 1)
        HStack(spacing: 10) {
            if let next, let file = order.first(where: { $0.filename == next }) {
                let guideFile = PRGuideLogic.file(next, in: guide)
                Text("Up next")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
                Text(file.filename)
                    .font(.system(size: 12, design: .monospaced))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                    .truncationMode(.head)
                if let guideFile {
                    if guideFile.category == PRGuideLogic.categoryMechanical {
                        TonePill(label: "Needs no reading", tone: "neutral")
                    } else if guideFile.view == PRGuideLogic.viewViewed {
                        TonePill(label: "Viewed", tone: "done")
                    } else {
                        TonePill(label: PRGuideLogic.levelLabel(guideFile.level), tone: PRGuideLogic.levelTone(guideFile.level))
                    }
                }
                Spacer(minLength: 8)
                Button("Open \u{203A}") { selectFile(next) }
                    .buttonStyle(.vesper(.outline))
                    .controlSize(.small)
            } else {
                Text("That's the last file.")
                    .font(.system(size: 12))
                    .foregroundStyle(p.secondaryText)
                Spacer(minLength: 8)
                Button("Submit review\u{2026}") { openPanel = .review }
                    .buttonStyle(.vesper(.primary))
                    .controlSize(.small)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
    }

    // MARK: Keys

    private func keyHints(changes: [PRDiffReadingLogic.ChangeStop], guide: PRReviewGuide?, p: NativePalette) -> some View {
        HStack(spacing: 14) {
            ForEach([("J/K", "change"), ("N/P", "file"), ("C", "comment"), ("V", "viewed & next"), ("S", "split")], id: \.0) { key, label in
                HStack(spacing: 4) {
                    Text(key)
                        .font(.system(size: 10, weight: .semibold, design: .monospaced))
                        .padding(.horizontal, 4)
                        .padding(.vertical, 1)
                        .overlay(RoundedRectangle(cornerRadius: 3).stroke(p.border))
                    Text(label)
                        .font(.system(size: 11))
                }
                .foregroundStyle(p.tertiaryText)
            }

            Spacer(minLength: 8)

            Text(changeIndex.map { "Change \($0 + 1) of \(changes.count)" } ?? "\(changes.count) \(changes.count == 1 ? "change" : "changes")")
                .font(.system(size: 11, design: .monospaced))
                .foregroundStyle(p.secondaryText)

            if let guide, !guide.stops.isEmpty {
                Button {
                    stepStop(-1, guide: guide)
                } label: {
                    Label("Previous stop", systemImage: "chevron.up")
                }
                .keyboardShortcut(.upArrow, modifiers: [.command, .option])
                .help("Previous guide stop (\u{2325}\u{2318}\u{2191})")

                Button {
                    stepStop(1, guide: guide)
                } label: {
                    Label(currentStopId == nil ? "Riskiest stop" : "Next stop", systemImage: "chevron.down")
                }
                .keyboardShortcut(.downArrow, modifiers: [.command, .option])
                .help("Next guide stop, riskiest first (\u{2325}\u{2318}\u{2193})")
            }
        }
        .buttonStyle(.borderless)
        .font(.system(size: 11))
        .padding(.horizontal, 16)
        .padding(.vertical, 6)
        .background(p.surface)
    }

    /// J/K change, N/P file, C comment, V viewed & next, S split. Keys typed into a comment or
    /// reply go to the text, never here.
    private func handleReaderKey(
        _ press: KeyPress,
        target: PRTarget,
        file: PRFile,
        guideFile: PRGuideFile?,
        paths: [String],
        changes: [PRDiffReadingLogic.ChangeStop]
    ) -> KeyPress.Result {
        guard press.modifiers.isDisjoint(with: [.command, .option, .control]) else { return .ignored }
        if let editor = NSApp.keyWindow?.firstResponder as? NSTextView, editor.isEditable { return .ignored }

        switch press.characters.lowercased() {
        case "j", "k":
            guard let index = PRDiffReadingLogic.step(from: changeIndex, by: press.characters.lowercased() == "j" ? 1 : -1, count: changes.count) else {
                return .handled
            }
            changeIndex = index
            let change = changes[index]
            focusedLocation = JumpLocation(path: file.filename, line: change.line, side: change.side)
        case "n", "p":
            if let path = PRDiffReadingLogic.adjacentPath(paths, current: file.filename, step: press.characters.lowercased() == "n" ? 1 : -1) {
                selectFile(path)
            }
        case "c":
            let change = changeIndex.flatMap { changes.indices.contains($0) ? changes[$0] : nil } ?? changes.first
            guard let change else { return .handled }
            if changeIndex == nil {
                changeIndex = 0
                focusedLocation = JumpLocation(path: file.filename, line: change.line, side: change.side)
            }
            commentRequest = PRDiffView.CommentRequest(line: change.line, side: change.side)
        case "v":
            if let guideFile, guideFile.view != PRGuideLogic.viewViewed {
                Task { await setViewed(target: target, guideFile: guideFile, viewed: true) }
            } else if let next = PRDiffReadingLogic.adjacentPath(paths, current: file.filename, step: 1) {
                selectFile(next)
            }
        case "s":
            diffModeRaw = (diffMode == .unified ? PRDiffView.Mode.split : .unified).rawValue
        default:
            return .ignored
        }
        return .handled
    }
}
