import SwiftUI
import VesperCore

/// A turn snapshot is independent of the current branch, which may already
/// have moved or disappeared by the time a historical reply is opened.
struct ChatTurnChangesView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    let chatId: String
    let target: ChatChangeTarget
    let showReview: () -> Void
    @State private var selectedIndex = 0

    var body: some View {
        let session = context.store.entry(API.getChat(id: chatId)).data
        let messages = context.store.entry(API.listChatMessages(id: chatId, limit: 200)).data?.messages ?? []
        VStack(spacing: 0) {
            HStack {
                Text("Changes").font(.headline)
                Spacer()
                Button("Branch review", action: showReview)
                    .buttonStyle(.borderless)
            }
            .padding(12)
            Divider()
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 12) {
                    if target.message == nil, session?.state == .running, session?.currentRunId == target.runId,
                       target.liveSince == ChatTurnActivity.runningSince(for: messages) {
                        liveChanges(since: ChatTurnActivity.runningSince(for: messages))
                    } else if let reply = target.resolved(in: messages) {
                        savedChanges(reply)
                    } else {
                        Text("No changes recorded for this turn.")
                            .foregroundStyle(theme.palette.secondaryText)
                    }
                }
                .padding(12)
            }
        }
        .foregroundStyle(theme.palette.text)
    }

    @ViewBuilder
    private func liveChanges(since: String?) -> some View {
        let request = ChatTurnActivity.liveEventsRequest(runId: target.runId, since: since)
        let persisted = context.store.entry(request).data?.events ?? []
        let start = since.map(APIDate.epoch) ?? 0
        let events = context.chatStreams.mergedEvents(
            persisted: persisted.map(ChatRunEvent.init), runId: target.runId
        ).filter { APIDate.epoch($0.at) >= start }
        let summary = ChatLiveTurn.diffSummary(events: events, includeHunks: true)
        ChatLiveDiffChipView(summary: summary, live: true, initiallyExpanded: true)
        checks(ChatTurnActivity.finishedTurn(events: events, outcome: .done, since: since).testCommands, live: true)
    }

    @ViewBuilder
    private func savedChanges(_ reply: ChatChangeTarget) -> some View {
        let files = reply.files
        let totals = ChatCodeReviewLogic.totals(for: files)
        if let branch = reply.message?.gitBranch, !branch.isEmpty {
            Label(branch, systemImage: "arrow.triangle.branch")
                .font(.callout)
                .lineLimit(1)
                .truncationMode(.middle)
        }
        HStack {
            Text("Files changed").font(.headline)
            Spacer()
            ChatLiveDiffCounts(additions: totals.additions, deletions: totals.deletions)
        }
        ForEach(files.indices, id: \.self) { index in
            let file = files[index]
            Button {
                selectedIndex = index
            } label: {
                HStack {
                    Image(systemName: "doc.text")
                    Text(file.path).lineLimit(1).truncationMode(.middle)
                    Spacer()
                    ChatLiveDiffCounts(additions: file.additions, deletions: file.deletions)
                }
                .padding(.horizontal, 8)
                .frame(height: 34)
                .background(selectedIndex == index ? theme.palette.accent.opacity(0.16) : Color.clear,
                            in: RoundedRectangle(cornerRadius: 8))
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help([file.repository, file.path].compactMap { $0 }.joined(separator: " / "))
        }
        if files.indices.contains(selectedIndex) {
            Divider()
            let file = files[selectedIndex]
            HStack {
                Text(file.path).font(.headline).lineLimit(1).truncationMode(.middle)
                Spacer()
                Button { selectedIndex -= 1 } label: { Image(systemName: "chevron.left") }
                    .disabled(selectedIndex == 0)
                    .accessibilityLabel("Previous file")
                Button { selectedIndex += 1 } label: { Image(systemName: "chevron.right") }
                    .disabled(selectedIndex + 1 >= files.count)
                    .accessibilityLabel("Next file")
            }
            .buttonStyle(.plain)
            ChatSavedFileChange(file: file).id(selectedIndex)
        } else if files.isEmpty {
            Text("No file changes recorded.")
        }
        checks(ChatTestCommand.history(store: context.store, target: reply), live: false)
    }

    @ViewBuilder
    private func checks(_ commands: [ChatTestCommand], live: Bool) -> some View {
        if !commands.isEmpty {
            Divider()
            Text("Tests and checks").font(.headline)
            ForEach(commands, id: \.seq) { check in
                let pending = !check.done
                let status = pending ? (live ? "Running" : "No result") : (check.failed ? "Failed" : "Passed")
                VStack(alignment: .leading, spacing: 5) {
                    Text(status)
                        .foregroundStyle(pending ? theme.palette.secondaryText :
                            (check.failed ? theme.swiftUIColor("pill-blocked-fg", fallback: .red) :
                                theme.swiftUIColor("state-done", fallback: .green)))
                    Text(check.command)
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .textSelection(.enabled)
                    if let output = check.output, !output.isEmpty {
                        DisclosureGroup("Output") {
                            Text(output)
                                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                .textSelection(.enabled)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                }
            }
        }
    }
}

private struct ChatSavedFileChange: View {
    @Environment(\.vesperTheme) private var theme
    let file: API.ChatCodeChange

    var body: some View {
        if let patch = file.patch, !patch.isEmpty {
            if case .success(let spec) = ChatDiffSpec.parse(patch) {
                ChatDiffCardView(spec: spec)
            } else {
                Text(patch).font(.caption.monospaced()).textSelection(.enabled)
            }
        } else if !file.truncated {
            Text(file.binary ? "Binary file" : "No patch recorded")
        }
        if file.truncated {
            Text("Diff truncated").foregroundStyle(theme.palette.secondaryText)
        }
    }
}
