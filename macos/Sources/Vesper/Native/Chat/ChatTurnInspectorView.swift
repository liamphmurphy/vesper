import SwiftUI
import VesperCore

/// Collapsible right-hand "Turn Inspector" drawer inside Chat (`chat.turn`).
/// Surfaces live touched files, expandable inline active diffs, Custom App /
/// mockup / canvas previews, and (when a repository is attached) the full
/// `ChatCodeInspectorView` via an Overview | Review mode toggle.
struct ChatTurnInspectorView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    enum Mode: String, CaseIterable {
        case overview = "Overview"
        case review = "Review"
    }

    let chatId: String
    var forceShowCode: Bool = false
    var startInReview: Bool = false
    var onConsumeStartInReview: () -> Void = {}
    var onOpenDesign: (String) -> Void = { _ in }
    var onOpenCanvas: (String) -> Void = { _ in }
    var onOpenRollback: () -> Void = {}
    /// A `run_script` call to expand and scroll to ("Open in Inspector" on a script step).
    var focusScriptId: String? = nil

    @State private var mode: Mode = .overview
    @State private var expandedPaths: Set<String> = []
    @State private var checkpointCount = 0
    @State private var showingPromoteEval = false

    private var chat: API.ChatSession? {
        context.store.entry(API.getChat(id: chatId)).data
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

    var body: some View {
        let p = theme.palette
        let showReviewToggle = hasCode
        let activeMode: Mode = showReviewToggle ? mode : .overview

        VStack(spacing: 0) {
            if showReviewToggle {
                HStack(spacing: 8) {
                    Picker("Turn view", selection: $mode) {
                        ForEach(Mode.allCases, id: \.self) { m in
                            Text(m.rawValue).tag(m)
                        }
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .controlSize(.small)
                    .frame(maxWidth: 160)

                    Spacer(minLength: 4)
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .overlay(alignment: .bottom) {
                    Rectangle().fill(p.rowBorder).frame(height: 1)
                }
            }

            if activeMode == .review {
                ChatCodeInspectorView(chatId: chatId)
                    .id("code:\(chatId)")
            } else {
                let current = summary
                ScrollViewReader { proxy in
                    ScrollView {
                        VStack(alignment: .leading, spacing: 14) {
                            statusHeader(summary: current, p: p)
                            filesSection(summary: current, p: p)
                            previewsSection(summary: current, p: p)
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
                        // The card appears once the run's events load, so try again a little later
                        // rather than polling (which would fight the person's own scrolling).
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
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .task(id: chatId) {
            if startInReview {
                mode = .review
                onConsumeStartInReview()
            }
            await loadCheckpointCount()
        }
        .onChange(of: focusScriptId, initial: true) { _, focus in
            // Scripts live on the Overview tab.
            if focus != nil { mode = .overview }
        }
        .onChange(of: startInReview) { _, requested in
            if requested {
                mode = .review
                onConsumeStartInReview()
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

    private func statusHeader(summary: ChatInspectorLogic.TurnSummary, p: NativePalette) -> some View {
        HStack(spacing: 8) {
            Circle()
                .fill(summary.isRunning ? p.accent : Color.green)
                .frame(width: 8, height: 8)
            Text(summary.isRunning ? "Turn active — watching changes" : "Latest turn snapshot")
                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                .foregroundStyle(p.text)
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
                Text("Touched Files & Active Diffs")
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
                    Button("Full review \u{2192}") {
                        mode = .review
                    }
                    .buttonStyle(.plain)
                    .font(.system(size: theme.pointSize(.micro), weight: .medium))
                    .foregroundStyle(p.accent)
                }
            }

            if summary.files.isEmpty {
                Text("Modified files and inline diffs for the active turn appear here as the persona edits code.")
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.secondaryText)
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
            } else {
                VStack(spacing: 6) {
                    ForEach(summary.files) { file in
                        fileCard(file: file, p: p)
                    }
                }
            }
        }
    }

    private func fileCard(file: ChatInspectorLogic.TurnFileItem, p: NativePalette) -> some View {
        let isExpanded = expandedPaths.contains(file.path)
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
                    ScrollView(.horizontal, showsIndicators: true) {
                        VStack(alignment: .leading, spacing: 1) {
                            ForEach(Array(file.patch.components(separatedBy: "\n").prefix(120).enumerated()), id: \.offset) { _, line in
                                Text(line.isEmpty ? " " : line)
                                    .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                                    .foregroundStyle(diffLineForeground(line, p: p))
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    .padding(.horizontal, 8)
                                    .background(diffLineBackground(line))
                            }
                        }
                        .padding(.vertical, 6)
                    }
                    .textSelection(.enabled)
                }
            }
        }
        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
    }

    private func previewsSection(summary: ChatInspectorLogic.TurnSummary, p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Custom Apps & Mockup Previews")
                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                .foregroundStyle(p.text)

            if summary.previews.isEmpty {
                Text("Custom Apps (/apps/<slug>), mockups, and canvases touched in this turn will appear here for one-click preview.")
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.secondaryText)
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
            } else {
                VStack(spacing: 6) {
                    ForEach(summary.previews) { item in
                        Button {
                            switch item.kind {
                            case .customApp:
                                context.openInNewTab(item.target)
                            case .design:
                                onOpenDesign(item.target)
                            case .canvas:
                                onOpenCanvas(item.target)
                            }
                        } label: {
                            HStack(spacing: 10) {
                                Image(systemName: previewIcon(item.kind))
                                    .foregroundStyle(p.accent)
                                    .frame(width: 20)
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(item.title)
                                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                                        .foregroundStyle(p.text)
                                    Text(item.subtitle)
                                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                        .foregroundStyle(p.secondaryText)
                                }
                                Spacer()
                                Image(systemName: "arrow.up.right")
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

    private func loadCheckpointCount() async {
        guard let client = context.store.client else { return }
        if let list = try? await client.listTurnCheckpoints(chatId: chatId) {
            checkpointCount = list.count
        }
    }

    private func statusBadge(_ status: String) -> String {
        switch status.lowercased() {
        case "added", "a": return "A"
        case "deleted", "d": return "D"
        case "renamed", "r": return "R"
        default: return "M"
        }
    }

    private func statusColor(_ status: String) -> Color {
        switch status.lowercased() {
        case "added", "a": return .green
        case "deleted", "d": return .red
        default: return .orange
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
        return .clear
    }

    private func previewIcon(_ kind: ChatInspectorLogic.TurnPreviewItem.Kind) -> String {
        switch kind {
        case .customApp: return "app.dashed"
        case .design: return "rectangle.3.group"
        case .canvas: return "doc.richtext"
        }
    }
}
