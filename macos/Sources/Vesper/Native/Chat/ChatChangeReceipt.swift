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

/// Only settled successes can fold. In particular, a pushed override can still
/// carry a failed gate report that must remain visible.
extension API.PushRequest {
    var canFoldInChat: Bool {
        guard state == .pushed, error?.isEmpty != false else { return false }
        guard let report = gateReport else { return true }
        return report.status == .passed && report.requireOverride != true
            && !PRGateConfigDisplay.isInconclusiveEnvironmentReport(report)
    }
}

struct ChatReplyResults: View {
    let target: ChatChangeTarget?
    let model: ChatScreenModel?
    let pushes: [API.PushRequest]

    var body: some View {
        let combined = pushes.count == 1 && pushes.first?.canFoldInChat == true
            && target?.files.isEmpty == false && model != nil
        if let target, let model, !target.files.isEmpty {
            ChatChangeReceipt(target: target, model: model, push: combined ? pushes.first : nil)
        }
        if !combined {
            ForEach(pushes, id: \.id) { request in
                if request.canFoldInChat {
                    ChatResultReceipt(push: request)
                } else {
                    ChatPushRequestCardView(request: request, liveRunId: target?.runId, liveSince: target?.window?.since)
                }
            }
        }
    }
}

struct ChatChangeReceipt: View {
    let target: ChatChangeTarget
    let model: ChatScreenModel
    var push: API.PushRequest?

    var body: some View {
        if !target.files.isEmpty {
            ChatResultReceipt(push: push, target: target, model: model)
        }
    }
}

private struct ChatResultReceipt: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    let push: API.PushRequest?
    var target: ChatChangeTarget?
    var model: ChatScreenModel?
    @State private var expanded = false

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 0) {
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 10) {
                    summary
                    Spacer(minLength: 0)
                    review
                }
                FlowLayout(spacing: 7) {
                    summary
                    review
                }
                .padding(.vertical, 8)
            }
            .font(.system(size: theme.pointSize(.small), weight: .medium))
            .monospacedDigit()
            .foregroundStyle(p.text)
            .buttonStyle(.plain)
            .padding(.horizontal, 12)
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)

            if expanded, let push {
                Divider()
                ChatPushRequestCardView(request: push)
            }
        }
        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
    }

    @ViewBuilder private var summary: some View {
        let p = theme.palette
        let success = theme.swiftUIColor("state-done", fallback: .green)
        let failure = theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        let files = target?.files ?? push?.files ?? []
        let totals = ChatCodeReviewLogic.totals(for: files)
        if let push {
            Button { expanded.toggle() } label: {
                Label("Pushed", systemImage: "checkmark.circle")
                    .foregroundStyle(success)
            }
            .help(expanded ? "Hide push details" : "Show branch, commits and gates")
            if let url = push.prUrl, !url.isEmpty {
                Button { context.openExternal(url) } label: {
                    Text(push.prNumber.map { "PR #" + String($0) } ?? "Open PR")
                    Image(systemName: "arrow.up.right.square")
                }
                .foregroundStyle(p.accent)
            }
        } else {
            Image(systemName: "chevron.left.forwardslash.chevron.right").foregroundStyle(p.secondaryText)
        }
        if !files.isEmpty {
            HStack(spacing: 6) {
                Text("\(files.count) \(files.count == 1 ? "file" : "files")")
                Text("+\(totals.additions)").foregroundStyle(success)
                Text("−\(totals.deletions)").foregroundStyle(failure)
            }
        }
        if let push {
            Button { expanded.toggle() } label: {
                if let report = push.gateReport, report.totalCount > 0 {
                    Text("\(report.passedCount)/\(report.totalCount) gates passed")
                }
                Image(systemName: expanded ? "chevron.down" : "chevron.right")
            }
            .foregroundStyle(p.secondaryText)
            .accessibilityLabel(expanded ? "Hide push details" : "Show push details")
        } else if let target {
            let checks = ChatTestCommand.history(store: context.store, target: target)
            if let status = ChatTestCommand.status(checks) {
                let count = status == .failed ? checks.filter(\.failed).count : checks.count
                let noun = count == 1 ? "1 check" : "\(count) checks"
                Text(status == .done ? "\(noun) passed" : "\(noun) failed")
                    .foregroundStyle(status == .done ? success : failure)
            }
        }
    }

    @ViewBuilder private var review: some View {
        if let target, let model {
            Button { model.toggleChanges(target) } label: {
                HStack(spacing: 5) {
                    Text(model.showingChanges(target) ? "Hide changes" : "View changes")
                    Image(systemName: "chevron.right")
                }
                .foregroundStyle(theme.palette.accent)
            }
        }
    }
}
