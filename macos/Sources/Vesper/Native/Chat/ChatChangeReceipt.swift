import SwiftUI
import VesperCore

/// A run can contain several replies. Use the transcript's existing window when available.
struct ChatChangeTarget {
    let runId: String
    var message: API.ChatMessage?
    var window: ChatTurnWindow?
    var liveSince: String?

    var files: [API.ChatCodeChange] {
        guard message?.role == .assistant, message?.runId == runId else { return [] }
        return message?.codeChanges ?? []
    }

    func resolved(in messages: [API.ChatMessage]) -> Self? {
        if message != nil, window != nil { return self }
        let windows = ChatTurnActivity.turnWindows(for: messages)
        let replies = messages.filter { reply in
            guard reply.runId == runId, let window = windows[reply.id] else { return false }
            return liveSince == nil || window.since == liveSince
        }
        guard let reply = message ?? (replies.count == 1 ? replies.first : nil) else { return nil }
        return Self(runId: runId, message: reply, window: windows[reply.id])
    }
}

extension ChatScreenModel {
    func showingChanges(_ target: ChatChangeTarget) -> Bool {
        guard let current = changeTarget, current.runId == target.runId else { return false }
        if let reply = current.message { return reply.id == target.message?.id }
        return current.liveSince == (target.window?.since ?? target.liveSince)
            && (target.message == nil || current.liveSince != nil)
    }

    func toggleChanges(_ target: ChatChangeTarget) {
        guard !target.runId.isEmpty else { return }
        if showingChanges(target) {
            inspectorOpen = false
            return
        }
        focusedScriptId = nil
        workbenchInitialMode = nil
        changeTarget = target
        inspectorTabId = ChatInspectorLogic.turnTabId
        inspectorOpen = true
    }
}

typealias ChatTestCommand = TaTestCommand

extension TaTestCommand {
    @MainActor
    static func history(store: QueryStore, target: ChatChangeTarget) -> [Self] {
        guard let reply = target.message, let window = target.window,
              let events = store.entry(API.listRunEvents(id: target.runId)).data?.events else { return [] }
        return ChatTurnActivity.finishedTurn(
            runId: target.runId, events: events, outcome: .done, since: window.since,
            until: reply.createdAt, end: APIDate.epoch(reply.createdAt)
        ).testCommands
    }

    static func status(_ commands: [Self]) -> ChatStepState? {
        guard !commands.isEmpty else { return nil }
        if commands.contains(where: \.failed) { return .failed }
        return commands.allSatisfy(\.done) ? .done : nil
    }
}

struct ChatChangeReceipt: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    let target: ChatChangeTarget
    let model: ChatScreenModel

    var body: some View {
        if !target.files.isEmpty {
            let files = target.files
            let totals = ChatCodeReviewLogic.totals(for: files)
            let checks = ChatTestCommand.history(store: context.store, target: target)
            let status = ChatTestCommand.status(checks)
            let count = status == .failed ? checks.filter(\.failed).count : checks.count
            let noun = count == 1 ? "1 check" : "\(count) checks"
            let success = theme.swiftUIColor("state-done", fallback: .green)
            let failure = theme.swiftUIColor("pill-blocked-fg", fallback: .red)
            Button {
                model.toggleChanges(target)
            } label: {
                HStack(spacing: 8) {
                    Image(systemName: "chevron.left.forwardslash.chevron.right").foregroundStyle(theme.palette.accent)
                    Text("\(files.count) \(files.count == 1 ? "file" : "files")")
                    Text("+\(totals.additions)").foregroundStyle(success)
                    Text("−\(totals.deletions)").foregroundStyle(failure)
                    if let status {
                        ViewThatFits(in: .horizontal) {
                            Label(status == .done ? "\(noun) passed" : "\(noun) failed",
                                  systemImage: status == .done ? "checkmark.circle" : "xmark.circle")
                            Image(systemName: status == .done ? "checkmark.circle" : "xmark.circle")
                        }
                        .foregroundStyle(status == .done ? success : failure)
                    }
                    Spacer(minLength: 0)
                    Text(model.showingChanges(target) ? "Hide changes" : "View changes").foregroundStyle(theme.palette.accent)
                    Image(systemName: "chevron.right").foregroundStyle(theme.palette.accent)
                }
                .font(.system(size: theme.pointSize(.small), weight: .medium))
                .monospacedDigit()
                .lineLimit(1)
                .foregroundStyle(theme.palette.text)
                .padding(.horizontal, 12)
                .frame(height: 50)
                .background(theme.palette.accent.opacity(0.09), in: RoundedRectangle(cornerRadius: 12))
                .overlay(RoundedRectangle(cornerRadius: 12).stroke(theme.palette.accent.opacity(0.22)))
            }
            .buttonStyle(.plain)
        }
    }
}
