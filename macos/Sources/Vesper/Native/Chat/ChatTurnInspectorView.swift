import AppKit
import SwiftUI
import VesperCore

/// Consolidated right-hand "Live Turn Workbench" inside Chat (`chat.turn`).
/// Unifies four focused modes in one inspector tab:
/// - `Live`: streaming touched files, inline diffs with per-line Mid-Turn Steer,
///   run scripts, and Custom App / mockup previews.
/// - `Branch`: full `ChatCodeInspectorView` (multi-repo tree, Shiki diffs, commits, review comments).
/// - `Visual`: auto-surfaced Before/After screenshot captures (`screenshot`)
///   and the embedded live Playground (`Preview | Logs`) when active.
/// - `Trace`: `ChatActivityInspectorView` (`List | Graph` Run DAG, live steps, and turn telemetry).
struct ChatTurnInspectorView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    typealias Mode = ChatInspectorLogic.WorkbenchMode

    let chatId: String
    var reviewModel: ChatScreenModel?
    var forceShowCode: Bool = false
    var initialMode: Mode? = nil
    var onConsumeInitialMode: () -> Void = {}
    var onOpenDesign: (String) -> Void = { _ in }
    var onOpenCanvas: (String) -> Void = { _ in }
    var onOpenRollback: () -> Void = {}
    var onOpenInDesktop: (() -> Void)? = nil
    var onOpenPlaygroundURL: (URL) -> Void = { NSWorkspace.shared.open($0) }
    /// A `run_script` call to expand and scroll to ("Open in Inspector" on a script step).
    var focusScriptId: String? = nil

    @State private var mode: Mode = .live
    @State private var expandedPaths: Set<String> = []
    @State private var checkpointCount = 0
    @State private var showingPromoteEval = false
    @State private var exportingTranscript = false

    // Inline Mid-Turn Line Steer composer state.
    @State private var steerTarget: LineSteerTarget?
    @State private var steerDraft = ""
    @State private var steerSending = false
    @State private var steerError: String?

    private struct LineSteerTarget: Equatable {
        let filePath: String
        let lineNumber: Int
        let hunkLine: String
    }

    private var chat: API.ChatSession? {
        context.store.entry(API.getChat(id: chatId)).data
    }

    private var harnessSupportsSteer: Bool {
        let models = context.store.entry(API.listChatModels()).data ?? []
        let caps = ChatHarnessCapabilityLogic.capabilities(for: chat?.harness, in: models)
        return ChatHarnessCapabilityLogic.supportsSteer(caps)
    }

    private var messages: [API.ChatMessage] {
        context.store.entry(API.listChatMessages(id: chatId, limit: 200)).data?.messages ?? []
    }

    private var codeReviews: [API.CodeReview] {
        context.store.entry(API.getChatCodeReview(id: chatId)).data?.repositories ?? []
    }

    private var canvases: [API.ChatCanvasSummary] {
        context.store.entry(API.listChatCanvases(id: chatId)).data?.canvases ?? []
    }

    private var steers: [API.ChatSteer] {
        context.store.entry(API.listChatSteers(id: chatId)).data?.steers ?? []
    }

    private var visualCaptures: [API.ChatVisualCapture] {
        context.store.entry(API.listChatVisualCaptures(id: chatId)).data?.captures ?? []
    }

    private var playgroundState: API.ChatPlaygroundState? {
        context.store.entry(API.getChatPlayground(id: chatId)).data
    }

    private var summary: ChatInspectorLogic.TurnSummary {
        ChatInspectorLogic.buildTurnSummary(
            isRunning: chat?.state == .running,
            messages: messages,
            codeReviews: codeReviews,
            canvases: canvases
        )
    }

    private var hasCode: Bool {
        ChatInspectorLogic.hasCodeReview(
            forceShowCode: forceShowCode,
            session: chat,
            codeReviews: codeReviews,
            messages: messages
        )
    }

    private var hasPlayground: Bool {
        playgroundState?.playground != nil || playgroundState?.savedSpec == true
    }

    private var visualBadgeCount: Int {
        visualCaptures.count + (hasPlayground ? 1 : 0)
    }

    var body: some View {
        if let reviewModel, let target = reviewModel.changeTarget {
            ChatTurnChangesView(chatId: chatId, target: target) {
                reviewModel.workbenchInitialMode = .branch
                reviewModel.changeTarget = nil
            }
            .id(target.message?.id ?? target.runId)
        } else {
            workbench
        }
    }

    private var workbench: some View {
        let p = theme.palette
        let currentSummary = summary

        return VStack(spacing: 0) {
            workbenchHeader(summary: currentSummary, p: p)

            switch mode {
            case .live:
                liveWorkbenchBody(summary: currentSummary, p: p)
            case .branch:
                ChatCodeInspectorView(chatId: chatId)
                    .id("code:\(chatId)")
            case .visual:
                visualWorkbenchBody(p: p)
            case .trace:
                ChatActivityInspectorView(chatId: chatId)
                    .id("trace:\(chatId)")
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .task(id: chatId) {
            if let requested = initialMode {
                mode = requested
                onConsumeInitialMode()
            }
            let steersReq = API.listChatSteers(id: chatId)
            let visualReq = API.listChatVisualCaptures(id: chatId)
            let pgReq = API.getChatPlayground(id: chatId)
            context.store.observe(steersReq)
            context.store.observe(visualReq)
            context.store.observe(pgReq)
            context.store.load(steersReq)
            context.store.load(visualReq)
            context.store.load(pgReq)
            await loadCheckpointCount()
            if expandedPaths.isEmpty, let first = summary.files.first {
                expandedPaths.insert(first.path)
            }
        }
        .onDisappear {
            context.store.stopObserving(API.listChatSteers(id: chatId).key)
            context.store.stopObserving(API.listChatVisualCaptures(id: chatId).key)
            context.store.stopObserving(API.getChatPlayground(id: chatId).key)
        }
        .onChange(of: summary.files.first?.path) { _, firstPath in
            if expandedPaths.isEmpty, let firstPath {
                expandedPaths.insert(firstPath)
            }
        }
        .onChange(of: focusScriptId, initial: true) { _, focus in
            if focus != nil { mode = .live }
        }
        .onChange(of: initialMode) { _, requested in
            if let requested {
                mode = requested
                onConsumeInitialMode()
            }
        }
        .sheet(isPresented: $showingPromoteEval) {
            ChatPromoteEvalSheet(
                chatId: chatId,
                defaultCaseName: chat?.title ?? "Chat Turn Case",
                messageSeq: messages.last(where: { $0.role == .assistant })?.seq ?? 0
            )
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
    }

    // MARK: - Header Bar

    private func workbenchHeader(summary: ChatInspectorLogic.TurnSummary, p: NativePalette) -> some View {
        HStack(spacing: 8) {
            Picker("Workbench mode", selection: $mode) {
                Text(summary.files.isEmpty ? "Live" : "Live (\(summary.files.count))").tag(Mode.live)
                Text("Branch").tag(Mode.branch)
                Text(visualBadgeCount == 0 ? "Visual" : "Visual (\(visualBadgeCount))").tag(Mode.visual)
                Text("Trace").tag(Mode.trace)
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .controlSize(.small)
            .frame(maxWidth: 310)

            Spacer(minLength: 4)

            transcriptExportMenu(p: p)

            if let onOpenInDesktop,
               let session = chat,
               session.archived != true,
               ChatScreen.hasDesktopRepositoryOrBranch(session) {
                Button(action: onOpenInDesktop) {
                    HStack(spacing: 4) {
                        Image(systemName: "desktopcomputer")
                            .font(.system(size: 10, weight: .semibold))
                        Text("Open in Desktop")
                            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                            .lineLimit(1)
                    }
                    .foregroundStyle(p.text)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(p.surface, in: Capsule())
                    .overlay(Capsule().stroke(p.border, lineWidth: 1))
                    .contentShape(Capsule())
                }
                .buttonStyle(.plain)
                .help("Open this chat\u{2019}s repository branch in a Desktop VM")
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .overlay(alignment: .bottom) {
            Rectangle().fill(p.rowBorder).frame(height: 1)
        }
    }

    // MARK: - Transcript Export

    private func transcriptExportMenu(p: NativePalette) -> some View {
        Menu {
            Button("Export Transcript…") {
                exportTranscript(includeDebugTrace: false)
            }
            Button("Export Debug Transcript (thoughts, tool calls, timing)…") {
                exportTranscript(includeDebugTrace: true)
            }
        } label: {
            Group {
                if exportingTranscript {
                    ProgressView().controlSize(.mini)
                } else {
                    Image(systemName: "square.and.arrow.up")
                        .imageScale(.small)
                        .foregroundStyle(p.secondaryText)
                }
            }
            .padding(.horizontal, 6)
            .padding(.vertical, 4)
            .contentShape(Rectangle())
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .disabled(exportingTranscript || chat == nil)
        .help("Export this chat's full transcript, optionally with the persona's thoughts, tool calls and timing")
    }

    private func exportTranscript(includeDebugTrace: Bool) {
        guard let session = chat, let client = context.store.client, !exportingTranscript else { return }
        exportingTranscript = true
        Task { @MainActor in
            defer { exportingTranscript = false }
            do {
                if let url = try await ChatExportHelper.exportFullTranscript(
                    session: session,
                    client: client,
                    includeDebugTrace: includeDebugTrace
                ) {
                    context.showToast(ToastItemModel(
                        id: "chat.transcript.export.ok",
                        title: "Exported \(url.lastPathComponent)",
                        tone: .success
                    ))
                }
            } catch is CancellationError {
                return
            } catch {
                context.showToast(ToastItemModel(
                    id: "chat.transcript.export.err",
                    title: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                ))
            }
        }
    }

    // MARK: - Live Tab

    private func liveWorkbenchBody(summary: ChatInspectorLogic.TurnSummary, p: NativePalette) -> some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    statusHeader(summary: summary, p: p)
                    filesSection(summary: summary, p: p)
                    previewsSection(summary: summary, p: p)
                    ChatTurnInspectorScriptsSection(
                        session: chat,
                        messages: messages,
                        focusScriptId: focusScriptId
                    )
                }
                .padding(14)
            }
            .task(id: focusScriptId) {
                guard let focusScriptId else { return }
                for delay in [150, 800] {
                    try? await Task.sleep(for: .milliseconds(delay))
                    guard !Task.isCancelled else { return }
                    withAnimation(.easeInOut(duration: 0.2)) {
                        proxy.scrollTo(ChatTurnInspectorScriptsSection.anchorId(focusScriptId), anchor: .top)
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(p.background)
    }

    private func statusHeader(summary: ChatInspectorLogic.TurnSummary, p: NativePalette) -> some View {
        HStack(spacing: 8) {
            Circle()
                .fill(summary.isRunning ? p.accent : Color.green)
                .frame(width: 8, height: 8)
            Text(ccChatCapabilityLiveDiffStatus(isRunning: summary.isRunning, supportsSteer: harnessSupportsSteer))
                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                .foregroundStyle(p.text)
                .lineLimit(1)
            Spacer()
            if !summary.isRunning && !messages.isEmpty {
                Button {
                    showingPromoteEval = true
                } label: {
                    Label("Promote to Eval", systemImage: "flask")
                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        .foregroundStyle(p.accent)
                }
                .buttonStyle(.plain)
                .help("Save this turn as a repeatable Eval Lab test case")
            }
            if checkpointCount > 0 {
                Button {
                    onOpenRollback()
                } label: {
                    Label("Roll back", systemImage: "arrow.uturn.backward")
                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        .foregroundStyle(p.accent)
                }
                .buttonStyle(.plain)
            }
        }
        .padding(10)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
    }

    private func filesSection(summary: ChatInspectorLogic.TurnSummary, p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                Text("Touched Files & Live Diffs")
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                if !summary.files.isEmpty {
                    Text("\(summary.files.count)")
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.secondaryText)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(p.surface, in: Capsule())
                }
                Spacer()
                if summary.totalAdditions > 0 {
                    Text("+\(summary.totalAdditions)")
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(Color.green)
                }
                if summary.totalDeletions > 0 {
                    Text("-\(summary.totalDeletions)")
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(Color.red)
                }
                if !summary.files.isEmpty && hasCode {
                    Button("Branch diff \u{2192}") {
                        mode = .branch
                    }
                    .buttonStyle(.plain)
                    .font(.system(size: theme.pointSize(.micro), weight: .medium))
                    .foregroundStyle(p.accent)
                }
            }

            if summary.files.isEmpty {
                Text("Modified files and live diffs appear here as the persona edits code. Click any diff line while a turn is running to queue a line-anchored steer.")
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.secondaryText)
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
            } else {
                VStack(spacing: 8) {
                    ForEach(summary.files) { file in
                        fileCard(file: file, isRunning: summary.isRunning, p: p)
                    }
                }
            }
        }
    }

    private func fileCard(file: ChatInspectorLogic.TurnFileItem, isRunning: Bool, p: NativePalette) -> some View {
        let isExpanded = expandedPaths.contains(file.path)
        let anchoredSteers = steers.filter {
            ($0.state == .pending || $0.state == .delivered) && $0.filePath?.value == file.path
        }

        return VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(.easeInOut(duration: 0.14)) {
                    if isExpanded {
                        expandedPaths.remove(file.path)
                    } else {
                        expandedPaths.insert(file.path)
                    }
                }
            } label: {
                HStack(spacing: 8) {
                    Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(p.tertiaryText)
                    Text(statusBadge(file.status))
                        .font(.system(size: theme.pointSize(.micro), weight: .bold, design: .monospaced))
                        .foregroundStyle(statusColor(file.status))
                        .frame(width: 16)
                    Text(file.path)
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    if !anchoredSteers.isEmpty {
                        Text("⚡ \(anchoredSteers.count)")
                            .font(.system(size: 9, weight: .bold))
                            .foregroundStyle(p.accent)
                            .padding(.horizontal, 5)
                            .padding(.vertical, 1)
                            .background(p.accent.opacity(0.16), in: Capsule())
                    }
                    Spacer(minLength: 4)
                    if file.additions > 0 {
                        Text("+\(file.additions)")
                            .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                            .foregroundStyle(Color.green)
                    }
                    if file.deletions > 0 {
                        Text("-\(file.deletions)")
                            .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                            .foregroundStyle(Color.red)
                    }
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 8)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

            if isExpanded {
                Divider().overlay(p.rowBorder)
                if file.patch.isEmpty {
                    Text("No unified diff lines available yet.")
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(p.tertiaryText)
                        .padding(10)
                } else {
                    let parsedLines = parsedPatchLines(file.patch)
                    ScrollView(.horizontal, showsIndicators: true) {
                        VStack(alignment: .leading, spacing: 1) {
                            ForEach(parsedLines) { row in
                                let lineSteers = anchoredSteers.filter { $0.lineNumber?.value == row.newLine }
                                let isTargeting = steerTarget?.filePath == file.path && steerTarget?.lineNumber == row.newLine
                                VStack(alignment: .leading, spacing: 0) {
                                    HStack(spacing: 6) {
                                        Text(row.newLine.map(String.init) ?? "")
                                            .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                            .foregroundStyle(p.tertiaryText)
                                            .frame(width: 34, alignment: .trailing)

                                        if isRunning, let ln = row.newLine, !row.isHeader {
                                            Button {
                                                steerError = nil
                                                if isTargeting {
                                                    steerTarget = nil
                                                } else {
                                                    steerTarget = LineSteerTarget(
                                                        filePath: file.path,
                                                        lineNumber: ln,
                                                        hunkLine: row.text
                                                    )
                                                    steerDraft = ""
                                                }
                                            } label: {
                                                Image(systemName: isTargeting ? "xmark" : "plus")
                                                    .font(.system(size: 9, weight: .bold))
                                                    .foregroundStyle(isTargeting ? Color.white : p.accent)
                                                    .frame(width: 16, height: 16)
                                                    .background(
                                                        isTargeting ? p.accent : p.accent.opacity(0.15),
                                                        in: RoundedRectangle(cornerRadius: 4)
                                                    )
                                            }
                                            .buttonStyle(.plain)
                                            .help(ChatHarnessCapabilityLogic.diffLineSteerHelpText(path: file.path, line: ln, supportsSteer: harnessSupportsSteer))
                                        } else {
                                            Color.clear.frame(width: 16, height: 16)
                                        }

                                        Text(row.text.isEmpty ? " " : row.text)
                                            .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                                            .foregroundStyle(diffLineForeground(row.text, p: p))
                                            .frame(maxWidth: .infinity, alignment: .leading)

                                        if !lineSteers.isEmpty {
                                            Text("⚡ Steered")
                                                .font(.system(size: 9, weight: .semibold))
                                                .foregroundStyle(p.accent)
                                                .padding(.horizontal, 6)
                                                .padding(.vertical, 2)
                                                .background(p.accent.opacity(0.18), in: RoundedRectangle(cornerRadius: 4))
                                        }
                                    }
                                    .padding(.horizontal, 8)
                                    .padding(.vertical, 2)
                                    .background(
                                        isTargeting || !lineSteers.isEmpty
                                            ? p.accent.opacity(0.16)
                                            : diffLineBackground(row.text)
                                    )

                                    if isTargeting, let target = steerTarget {
                                        inlineLineSteerBox(target: target, p: p)
                                    }
                                }
                            }
                        }
                        .padding(.vertical, 6)
                        .frame(minWidth: 420, alignment: .leading)
                    }
                    .textSelection(.enabled)
                }
            }
        }
        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
    }

    private func inlineLineSteerBox(target: LineSteerTarget, p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                Text("⚡ Mid-Turn Steer at \(enPrCrBaseName(path: target.filePath)):\(target.lineNumber)")
                    .font(.system(size: theme.pointSize(.micro), weight: .bold))
                    .foregroundStyle(p.accent)
                Spacer()
                Text("Injects before next step")
                    .font(.system(size: 10, weight: .medium))
                    .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
            }

            TextField("Tell the persona what to adjust at this line…", text: $steerDraft, axis: .vertical)
                .textFieldStyle(.plain)
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(p.text)
                .lineLimit(2...5)
                .padding(8)
                .background(p.background, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))
                .onSubmit { submitLineSteer(target) }

            if let steerError {
                Text(steerError)
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(Color.red)
            }

            HStack {
                Button("Cancel") {
                    steerTarget = nil
                    steerDraft = ""
                    steerError = nil
                }
                .buttonStyle(.vesper())
                .controlSize(.small)

                Spacer()

                Button {
                    submitLineSteer(target)
                } label: {
                    if steerSending {
                        ProgressView().controlSize(.small)
                    } else {
                        Text("Queue Steer")
                    }
                }
                .buttonStyle(.vesper(.primary))
                .controlSize(.small)
                .disabled(steerSending || steerDraft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(10)
        .background(theme.swiftUIColor("surface-raised", fallback: p.surface), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.accent.opacity(0.65), lineWidth: 1.2))
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
    }

    private func submitLineSteer(_ target: LineSteerTarget) {
        let body = steerDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !body.isEmpty, !steerSending else { return }
        steerSending = true
        steerError = nil
        Task {
            defer { steerSending = false }
            do {
                _ = try await context.store.mutate(
                    API.steerChat(
                        id: chatId,
                        body: API.ChatSteerCreate(
                            body: body,
                            filePath: .value(target.filePath),
                            hunkContext: .value(target.hunkLine),
                            lineNumber: .value(target.lineNumber)
                        )
                    ),
                    invalidating: QueryInvalidation(resources: ["chats"])
                )
                _ = await context.store.refetch(API.listChatSteers(id: chatId))
                steerTarget = nil
                steerDraft = ""
                context.showToast(ToastItemModel(
                    id: "workbench.steer.\(target.lineNumber)",
                    title: "Queued steer at \(enPrCrBaseName(path: target.filePath)):\(target.lineNumber)",
                    tone: .success
                ))
            } catch {
                steerError = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    // MARK: - Visual Tab (Screenshots + Embedded Playground)

    private func visualWorkbenchBody(p: NativePalette) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                visualCapturesSection(p: p)

                if hasPlayground {
                    VStack(alignment: .leading, spacing: 8) {
                        HStack(spacing: 6) {
                            Image(systemName: "play.rectangle.fill")
                                .font(.system(size: 11))
                                .foregroundStyle(p.accent)
                            Text("Live Playground")
                                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                .foregroundStyle(p.text)
                            Spacer()
                        }
                        ChatPlaygroundPanelView(
                            chatId: chatId,
                            onOpenPlayground: onOpenPlaygroundURL
                        )
                        .frame(minHeight: 420)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                    }
                }
            }
            .padding(14)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(p.background)
    }

    private func visualCapturesSection(p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                Circle()
                    .fill(Color.blue)
                    .frame(width: 7, height: 7)
                Text("Live Visual Previews · screenshot")
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                Spacer()
                if !visualCaptures.isEmpty {
                    Text("\(visualCaptures.count)")
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.secondaryText)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(p.surface, in: Capsule())
                }
            }

            if visualCaptures.isEmpty {
                Text("Before/After screenshots captured during coding turns (`screenshot` + `save_file`) appear here automatically alongside any active Playground.")
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.secondaryText)
                    .padding(12)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
            } else if visualCaptures.count >= 2 {
                // Pair the two most recent captures as Before (older) and After (newest).
                let after = visualCaptures[0]
                let before = visualCaptures[1]
                HStack(alignment: .top, spacing: 10) {
                    VisualCaptureCardView(capture: before, badge: "BEFORE", badgeColor: .red)
                    VisualCaptureCardView(capture: after, badge: "AFTER", badgeColor: .green)
                }
                if visualCaptures.count > 2 {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Earlier Captures")
                            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                            .foregroundStyle(p.secondaryText)
                        ForEach(visualCaptures.dropFirst(2), id: \.id) { cap in
                            VisualCaptureCardView(capture: cap, badge: nil, badgeColor: p.accent)
                        }
                    }
                    .padding(.top, 4)
                }
            } else if let latest = visualCaptures.first {
                VisualCaptureCardView(capture: latest, badge: "LATEST", badgeColor: p.accent)
            }
        }
    }

    // MARK: - Previews & Helpers

    private func previewsSection(summary: ChatInspectorLogic.TurnSummary, p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Custom Apps & Mockup Previews")
                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                .foregroundStyle(p.text)

            if summary.previews.isEmpty {
                Text("Custom Apps (`/apps/<slug>`), Designs, and Canvases referenced in this chat appear here for one-click opening.")
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.secondaryText)
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
            } else {
                VStack(spacing: 6) {
                    ForEach(summary.previews) { preview in
                        Button {
                            openPreview(preview)
                        } label: {
                            HStack(spacing: 8) {
                                Image(systemName: previewIcon(preview.kind))
                                    .font(.system(size: 12))
                                    .foregroundStyle(p.accent)
                                    .frame(width: 20)
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(preview.title)
                                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                                        .foregroundStyle(p.text)
                                        .lineLimit(1)
                                    Text(previewSubtitle(preview))
                                        .font(.system(size: theme.pointSize(.micro)))
                                        .foregroundStyle(p.tertiaryText)
                                }
                                Spacer()
                                Image(systemName: "arrow.up.right.square")
                                    .font(.system(size: 11))
                                    .foregroundStyle(p.tertiaryText)
                            }
                            .padding(10)
                            .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                            .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
        }
    }

    private struct PatchLineRow: Identifiable {
        let id: Int
        let text: String
        let newLine: Int?
        let isHeader: Bool
    }

    private func parsedPatchLines(_ patch: String) -> [PatchLineRow] {
        var rows: [PatchLineRow] = []
        var currentNewLine = 0
        for (idx, line) in patch.components(separatedBy: "\n").prefix(120).enumerated() {
            if line.hasPrefix("@@") {
                if let plusIdx = line.range(of: "+") {
                    let afterPlus = line[plusIdx.upperBound...]
                    let digits = afterPlus.prefix { $0.isNumber }
                    if let parsed = Int(digits) {
                        currentNewLine = parsed
                    }
                }
                rows.append(PatchLineRow(id: idx, text: line, newLine: nil, isHeader: true))
            } else if line.hasPrefix("---") || line.hasPrefix("+++") {
                rows.append(PatchLineRow(id: idx, text: line, newLine: nil, isHeader: true))
            } else if line.hasPrefix("-") {
                rows.append(PatchLineRow(id: idx, text: line, newLine: nil, isHeader: false))
            } else {
                let ln = currentNewLine > 0 ? currentNewLine : idx + 1
                rows.append(PatchLineRow(id: idx, text: line, newLine: ln, isHeader: false))
                if currentNewLine > 0 { currentNewLine += 1 }
            }
        }
        return rows
    }

    private func openPreview(_ preview: ChatInspectorLogic.TurnPreviewItem) {
        switch preview.kind {
        case .customApp:
            let slug = preview.target.replacingOccurrences(of: "/apps/", with: "")
            if !slug.isEmpty {
                context.openStandaloneCustomApp(slug: slug)
            } else {
                context.navigate(preview.target)
            }
        case .design:
            onOpenDesign(preview.target)
        case .canvas:
            onOpenCanvas(preview.target)
        }
    }

    private func previewIcon(_ kind: ChatInspectorLogic.TurnPreviewItem.Kind) -> String {
        switch kind {
        case .customApp: "square.grid.2x2"
        case .design: "rectangle.on.rectangle.angled"
        case .canvas: "doc.richtext"
        }
    }

    private func previewSubtitle(_ preview: ChatInspectorLogic.TurnPreviewItem) -> String {
        switch preview.kind {
        case .customApp: preview.target
        case .design: "Design mockup"
        case .canvas: "Canvas draft"
        }
    }

    private func statusBadge(_ status: String) -> String {
        switch status.lowercased() {
        case "added": "A"
        case "deleted": "D"
        case "renamed": "R"
        default: "M"
        }
    }

    private func statusColor(_ status: String) -> Color {
        switch status.lowercased() {
        case "added": .green
        case "deleted": .red
        case "renamed": .orange
        default: .blue
        }
    }

    private func diffLineForeground(_ line: String, p: NativePalette) -> Color {
        if line.hasPrefix("+") && !line.hasPrefix("+++") { return .green }
        if line.hasPrefix("-") && !line.hasPrefix("---") { return .red }
        if line.hasPrefix("@@") { return p.accent }
        return p.text
    }

    private func diffLineBackground(_ line: String) -> Color {
        if line.hasPrefix("+") && !line.hasPrefix("+++") { return Color.green.opacity(0.08) }
        if line.hasPrefix("-") && !line.hasPrefix("---") { return Color.red.opacity(0.08) }
        if line.hasPrefix("@@") { return Color.blue.opacity(0.06) }
        return .clear
    }

    private func loadCheckpointCount() async {
        guard let client = context.store.client else { return }
        if let list = try? await apiTurnCheckpointsList(config: client.rustSessionConfig, transport: client.asRustTransport(), chatId: chatId) {
            checkpointCount = list.count
        }
    }
}

/// Authenticated image preview card for `GET /chats/{id}/visual-captures`.
private struct VisualCaptureCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let capture: API.ChatVisualCapture
    let badge: String?
    let badgeColor: Color

    @State private var image: NSImage?
    @State private var failed = false

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                if let badge {
                    Text(badge)
                        .font(.system(size: 9, weight: .bold))
                        .foregroundStyle(badgeColor)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(badgeColor.opacity(0.16), in: RoundedRectangle(cornerRadius: 4))
                }
                Text(capture.filename)
                    .font(.system(size: theme.pointSize(.micro), weight: .medium, design: .monospaced))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Spacer(minLength: 4)
            }

            Group {
                if let image {
                    Image(nsImage: image)
                        .resizable()
                        .aspectRatio(contentMode: .fit)
                        .frame(maxWidth: .infinity, maxHeight: 210)
                        .clipShape(RoundedRectangle(cornerRadius: 6))
                } else if failed {
                    Text("Could not load capture preview.")
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(p.tertiaryText)
                        .frame(maxWidth: .infinity, minHeight: 90)
                } else {
                    ProgressView()
                        .controlSize(.small)
                        .frame(maxWidth: .infinity, minHeight: 90)
                }
            }
            .background(p.background, in: RoundedRectangle(cornerRadius: 6))
        }
        .padding(8)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(badge == "AFTER" ? Color.green.opacity(0.6) : p.border))
        .task(id: capture.url) {
            await loadImage()
        }
    }

    private func loadImage() async {
        guard let client = context.store.client else { return }
        guard let url = URL(string: capture.url, relativeTo: client.baseURL) else {
            failed = true
            return
        }
        var req = URLRequest(url: url)
        client.authorize(&req)
        do {
            let (data, resp) = try await URLSession.shared.data(for: req)
            guard let http = resp as? HTTPURLResponse, (200..<300).contains(http.statusCode),
                  let decoded = NSImage(data: data) else {
                failed = true
                return
            }
            image = decoded
        } catch {
            failed = true
        }
    }
}
