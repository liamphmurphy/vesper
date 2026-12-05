import SwiftUI
import VesperCore

/// Live 4-bucket Space Coordinator thread rail (Waiting on You, Working, Ready for Review, Resolved)
/// plus pending Space memory proposals and inline budget/approval controls.
/// Rendered both inside `SpaceScreen` (main Space Hub) and inside `ChatScreen`'s right inspector
/// when viewing a Space Coordinator chat.
struct SpaceCoordinatorRailView: View {
    let spaceId: String
    var compact: Bool = false

    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    @State private var showResolved = false
    @State private var busyIds: Set<String> = []
    @State private var actionError: String?
    @State private var watchedKeys: [QueryKey] = []

    private var threadsRequest: APIRequest<API.SpaceCoordinatorThreadsResponse> {
        API.listChatSpaceCoordinatorThreads(spaceId: spaceId)
    }

    private var proposalsRequest: APIRequest<API.SpaceMemoryProposalList> {
        API.listChatSpaceMemoryProposals(spaceId: spaceId, state: .pending)
    }

    private var inboxRequest: APIRequest<API.ListInboxResponse> {
        API.listInbox(spaceId: spaceId)
    }

    var body: some View {
        let p = theme.palette
        let threadsEntry = context.store.entry(threadsRequest)
        let response = threadsEntry.data
        let grouped = SpaceCoordinatorLogic.groupThreads(response?.threads ?? [])
        let proposals = (context.store.entry(proposalsRequest).data?.proposals ?? []).filter { $0.state == .pending }
        let openApprovals = (context.store.entry(inboxRequest).data?.items ?? []).filter { item in
            !item.resolved && !item.read && item.needsYou
                && (item.kind.rawValue == "approval" || item.kind.rawValue == "connector_approval" || item.kind.rawValue == "secret_approval" || item.kind.rawValue == "vm_dep_approval")
        }

        let waitingTotal = grouped.waitingOnYou.count + proposals.count + openApprovals.count

        let content = VStack(alignment: .leading, spacing: compact ? 12 : 16) {
            if let response {
                summaryStrip(response: response, waitingCount: waitingTotal, p: p)
            }

            if let actionError {
                Text(actionError)
                    .font(.system(size: 11.5))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            if let err = threadsEntry.error, response == nil {
                Text("Couldn\u{2019}t load coordinator threads: \(err.userMessage)")
                    .font(.system(size: 12))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            } else if response == nil && threadsEntry.isFetching {
                ProgressView("Loading threads\u{2026}")
                    .controlSize(.small)
                    .padding(.vertical, 8)
            } else if grouped.totalCount == 0 && proposals.isEmpty && openApprovals.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    Text("No parallel threads yet")
                        .font(.system(size: 12.5, weight: .medium))
                        .foregroundStyle(p.secondaryText)
                    Text("Message the Coordinator to delegate isolated work threads.")
                        .font(.system(size: 11.5))
                        .foregroundStyle(p.tertiaryText)
                }
                .padding(12)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
            } else {
                if waitingTotal > 0 {
                    bucketSection(
                        title: "Waiting on You",
                        count: waitingTotal,
                        accent: theme.swiftUIColor("state-waiting", fallback: .orange),
                        p: p
                    ) {
                        ForEach(proposals, id: \.id) { proposal in
                            memoryProposalCard(proposal, p: p)
                        }
                        ForEach(openApprovals, id: \.id) { item in
                            inlineApprovalCard(item, p: p)
                        }
                        ForEach(grouped.waitingOnYou, id: \.chatId) { thread in
                            threadCard(thread, p: p)
                        }
                    }
                }

                if !grouped.working.isEmpty {
                    bucketSection(
                        title: "Working",
                        count: grouped.working.count,
                        accent: theme.swiftUIColor("state-done", fallback: .green),
                        p: p
                    ) {
                        ForEach(grouped.working, id: \.chatId) { thread in
                            threadCard(thread, p: p)
                        }
                    }
                }

                if !grouped.readyForReview.isEmpty {
                    bucketSection(
                        title: "Ready for Review",
                        count: grouped.readyForReview.count,
                        accent: p.accent,
                        p: p
                    ) {
                        ForEach(grouped.readyForReview, id: \.chatId) { thread in
                            threadCard(thread, p: p)
                        }
                    }
                }

                if !grouped.resolved.isEmpty {
                    VStack(alignment: .leading, spacing: 8) {
                        Button {
                            withAnimation(.easeInOut(duration: 0.15)) { showResolved.toggle() }
                        } label: {
                            HStack(spacing: 6) {
                                Image(systemName: showResolved ? "chevron.down" : "chevron.right")
                                    .font(.system(size: 9.5, weight: .semibold))
                                    .foregroundStyle(p.tertiaryText)
                                Text("RESOLVED")
                                    .font(.system(size: 10.5, weight: .semibold))
                                    .foregroundStyle(p.tertiaryText)
                                countBadge(grouped.resolved.count, color: p.tertiaryText, p: p)
                                Spacer()
                            }
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)

                        if showResolved {
                            VStack(spacing: 8) {
                                ForEach(grouped.resolved, id: \.chatId) { thread in
                                    threadCard(thread, p: p)
                                }
                            }
                        }
                    }
                }
            }
        }

        Group {
            if compact {
                ScrollView {
                    content
                        .padding(14)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            } else {
                content
            }
        }
        .task(id: spaceId) {
            syncWatches()
        }
        .onDisappear {
            for key in watchedKeys { context.store.stopObserving(key) }
            watchedKeys = []
        }
    }

    // MARK: - Subviews

    private func summaryStrip(
        response: API.SpaceCoordinatorThreadsResponse,
        waitingCount: Int,
        p: NativePalette
    ) -> some View {
        HStack(spacing: 8) {
            pill(
                text: "\(response.activeCount)/\(response.maxParallel) parallel",
                fg: response.activeCount > 0 ? theme.swiftUIColor("state-done", fallback: .green) : p.secondaryText,
                p: p
            )
            pill(
                text: "Tier: \(SpaceCoordinatorLogic.tierLabel(response.defaultTier))",
                fg: p.secondaryText,
                p: p
            )
            if let cap = response.defaultBudgetCap, cap > 0 {
                pill(
                    text: "Cap: \(SpacesLogic.formatTokens(cap, precise: true))",
                    fg: p.secondaryText,
                    p: p
                )
            }
            Spacer(minLength: 4)
            if waitingCount > 0 {
                pill(
                    text: "\(waitingCount) waiting",
                    fg: theme.swiftUIColor("state-waiting", fallback: .orange),
                    p: p
                )
            }
        }
    }

    private func bucketSection<Content: View>(
        title: String,
        count: Int,
        accent: Color,
        p: NativePalette,
        @ViewBuilder content: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                Circle()
                    .fill(accent)
                    .frame(width: 7, height: 7)
                Text(title.uppercased())
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(p.secondaryText)
                countBadge(count, color: accent, p: p)
                Spacer()
            }
            VStack(spacing: 8) {
                content()
            }
        }
    }

    private func threadCard(_ thread: API.SpaceCoordinatorThread, p: NativePalette) -> some View {
        let isBusy = busyIds.contains(thread.chatId)
        let isWorking = thread.coordinatorState == .working || thread.chatState == .running
        let isPaused = thread.coordinatorState == .pausedBudget

        return VStack(alignment: .leading, spacing: 8) {
            Button {
                context.navigate("/chat/\(thread.chatId)")
            } label: {
                VStack(alignment: .leading, spacing: 6) {
                    HStack(spacing: 7) {
                        if isWorking {
                            Circle()
                                .fill(theme.swiftUIColor("state-done", fallback: .green))
                                .frame(width: 7, height: 7)
                        }
                        WorkPersonaAvatarView(
                            id: thread.personaId,
                            handle: nil,
                            name: thread.personaName ?? "Assistant",
                            size: 18,
                            active: isWorking
                        )
                        Text(thread.title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "Untitled thread" : thread.title)
                            .font(.system(size: 13, weight: .semibold))
                            .foregroundStyle(p.text)
                            .lineLimit(1)
                        Spacer(minLength: 4)
                        Text(APIDate.shortAgo(thread.updatedAt))
                            .font(.system(size: 10.5))
                            .foregroundStyle(p.tertiaryText)
                    }

                    HStack(spacing: 6) {
                        pill(text: SpaceCoordinatorLogic.tierLabel(thread.tier), fg: p.secondaryText, p: p)
                        if isPaused {
                            pill(
                                text: SpaceCoordinatorLogic.budgetPausedReasonLabel(thread.budgetPausedReason),
                                fg: theme.swiftUIColor("state-waiting", fallback: .orange),
                                p: p
                            )
                        }
                        if thread.pendingApprovals > 0 {
                            pill(
                                text: "\(thread.pendingApprovals) approval\(thread.pendingApprovals == 1 ? "" : "s")",
                                fg: theme.swiftUIColor("state-waiting", fallback: .orange),
                                p: p
                            )
                        }
                        if let prNum = thread.prNumber, prNum > 0 {
                            pill(text: "PR #\(prNum)", fg: p.accent, p: p)
                        } else if let branch = thread.branches?.first, !branch.isEmpty {
                            pill(text: branch, fg: p.secondaryText, p: p)
                        }
                        Spacer(minLength: 4)
                        Text(SpaceCoordinatorLogic.budgetLabel(used: thread.tokensUsed, cap: thread.tokenBudgetCap))
                            .font(.system(size: 10.5).monospacedDigit())
                            .foregroundStyle(p.tertiaryText)
                    }

                    if let fraction = SpaceCoordinatorLogic.budgetFraction(used: thread.tokensUsed, cap: thread.tokenBudgetCap) {
                        GeometryReader { geo in
                            ZStack(alignment: .leading) {
                                Capsule().fill(p.border.opacity(0.6))
                                Capsule()
                                    .fill(fraction >= 0.95 ? theme.swiftUIColor("state-waiting", fallback: .orange) : p.accent)
                                    .frame(width: max(2, geo.size.width * fraction))
                            }
                        }
                        .frame(height: 3)
                    }

                    if let summary = thread.digest?.summary.trimmingCharacters(in: .whitespacesAndNewlines), !summary.isEmpty {
                        Text(summary)
                            .font(.system(size: 11.5))
                            .foregroundStyle(p.secondaryText)
                            .lineLimit(2)
                    } else if let note = thread.resolutionNote?.trimmingCharacters(in: .whitespacesAndNewlines), !note.isEmpty {
                        Text(note)
                            .font(.system(size: 11.5))
                            .foregroundStyle(p.secondaryText)
                            .lineLimit(2)
                    } else if let brief = thread.brief?.trimmingCharacters(in: .whitespacesAndNewlines), !brief.isEmpty {
                        Text(brief)
                            .font(.system(size: 11.5))
                            .foregroundStyle(p.tertiaryText)
                            .lineLimit(2)
                    }

                    if let files = thread.digest?.filesChanged, !files.isEmpty {
                        Text("\(files.count) file\(files.count == 1 ? "" : "s") changed")
                            .font(.system(size: 10.5))
                            .foregroundStyle(p.tertiaryText)
                    }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

            if isPaused {
                HStack(spacing: 6) {
                    Button("+50k tokens") {
                        decideBudget(
                            chatId: thread.chatId,
                            body: API.SpaceThreadBudgetDecision(
                                action: .`continue`,
                                addTokens: SpaceCoordinatorLogic.defaultContinueTokens
                            )
                        )
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)

                    Button("Uncap") {
                        decideBudget(
                            chatId: thread.chatId,
                            body: API.SpaceThreadBudgetDecision(action: .`continue`, uncap: true)
                        )
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)

                    Button("Stop") {
                        decideBudget(
                            chatId: thread.chatId,
                            body: API.SpaceThreadBudgetDecision(action: .stop)
                        )
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)

                    if isBusy { ProgressView().controlSize(.mini) }
                    Spacer()
                }
                .disabled(isBusy)
            }
        }
        .padding(10)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .stroke(isPaused ? theme.swiftUIColor("state-waiting", fallback: .orange).opacity(0.45) : p.border)
        )
    }

    private func memoryProposalCard(_ proposal: API.SpaceMemoryProposal, p: NativePalette) -> some View {
        let isBusy = busyIds.contains(proposal.id)
        return VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Image(systemName: "brain")
                    .font(.system(size: 11))
                    .foregroundStyle(p.accent)
                Text("Space memory proposal")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(p.accent)
                Spacer()
                Text(APIDate.shortAgo(proposal.createdAt))
                    .font(.system(size: 10.5))
                    .foregroundStyle(p.tertiaryText)
            }
            Text(proposal.title)
                .font(.system(size: 12.5, weight: .semibold))
                .foregroundStyle(p.text)
            Text(proposal.fact)
                .font(.system(size: 11.5))
                .foregroundStyle(p.secondaryText)
                .lineLimit(3)
            if !proposal.why.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                Text(proposal.why)
                    .font(.system(size: 11))
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(2)
            }
            HStack(spacing: 6) {
                Button("Approve") {
                    decideMemoryProposal(proposalId: proposal.id, decision: .approve)
                }
                .buttonStyle(.borderedProminent)
                .tint(.green)
                .controlSize(.small)

                Button("Reject") {
                    decideMemoryProposal(proposalId: proposal.id, decision: .reject)
                }
                .buttonStyle(.bordered)
                .controlSize(.small)

                if isBusy { ProgressView().controlSize(.mini) }
                Spacer()
            }
            .disabled(isBusy)
        }
        .padding(10)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.accent.opacity(0.35)))
    }

    private func inlineApprovalCard(_ item: API.InboxItem, p: NativePalette) -> some View {
        let isBusy = busyIds.contains(item.id)
        let alert = DesktopAlert(
            title: item.title,
            body: item.summary,
            href: item.href,
            signature: "\(item.id):\(item.createdAt)",
            kind: item.kind.rawValue,
            itemId: item.id,
            runId: item.runId
        )
        let canDecide = NotificationLogic.decisionRequest(alert, .approve) != nil

        return VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Image(systemName: "hand.raised")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.swiftUIColor("state-waiting", fallback: .orange))
                Text(NotificationLogic.kindLabels[item.kind.rawValue] ?? "Approval")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(theme.swiftUIColor("state-waiting", fallback: .orange))
                Spacer()
                Text(APIDate.shortAgo(item.createdAt))
                    .font(.system(size: 10.5))
                    .foregroundStyle(p.tertiaryText)
            }
            Text(item.title)
                .font(.system(size: 12.5, weight: .semibold))
                .foregroundStyle(p.text)
                .lineLimit(2)
            if !item.summary.isEmpty {
                Text(item.summary)
                    .font(.system(size: 11.5))
                    .foregroundStyle(p.secondaryText)
                    .lineLimit(2)
            }
            HStack(spacing: 6) {
                if canDecide {
                    Button("Approve") {
                        decideInboxApproval(item: item, alert: alert, approve: true)
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(.green)
                    .controlSize(.small)

                    Button("Decline") {
                        decideInboxApproval(item: item, alert: alert, approve: false)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }
                if !item.href.isEmpty {
                    Button("Open") {
                        context.navigate(item.href)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }
                if isBusy { ProgressView().controlSize(.mini) }
                Spacer()
            }
            .disabled(isBusy)
        }
        .padding(10)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .stroke(theme.swiftUIColor("state-waiting", fallback: .orange).opacity(0.4))
        )
    }

    private func pill(text: String, fg: Color, p: NativePalette) -> some View {
        Text(text)
            .font(.system(size: 10.5, weight: .medium))
            .foregroundStyle(fg)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(p.background, in: Capsule())
            .overlay(Capsule().stroke(p.border, lineWidth: 1))
            .lineLimit(1)
    }

    private func countBadge(_ count: Int, color: Color, p: NativePalette) -> some View {
        Text("\(count)")
            .font(.system(size: 10, weight: .semibold).monospacedDigit())
            .foregroundStyle(color)
            .padding(.horizontal, 5)
            .padding(.vertical, 1)
            .background(color.opacity(0.14), in: Capsule())
    }

    // MARK: - Actions & Watches

    private func syncWatches() {
        for key in watchedKeys { context.store.stopObserving(key) }
        watchedKeys = []
        guard !spaceId.isEmpty else { return }

        func watch<T: Decodable & Sendable>(_ req: APIRequest<T>) {
            context.store.observe(req)
            context.store.load(req)
            watchedKeys.append(req.key)
        }

        watch(threadsRequest)
        watch(proposalsRequest)
        watch(inboxRequest)
    }

    private func decideBudget(chatId: String, body: API.SpaceThreadBudgetDecision) {
        guard !busyIds.contains(chatId) else { return }
        busyIds.insert(chatId)
        actionError = nil
        Task {
            defer { busyIds.remove(chatId) }
            do {
                _ = try await context.store.mutate(
                    API.decideSpaceThreadBudget(spaceId: spaceId, chatId: chatId, body: body),
                    invalidating: QueryInvalidation(resources: ["chat-spaces", "spaces", "chats", "inbox"])
                )
            } catch {
                actionError = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func decideMemoryProposal(proposalId: String, decision: API.SpaceMemoryProposalDecision.Decision) {
        guard !busyIds.contains(proposalId) else { return }
        busyIds.insert(proposalId)
        actionError = nil
        Task {
            defer { busyIds.remove(proposalId) }
            do {
                _ = try await context.store.mutate(
                    API.decideChatSpaceMemoryProposal(
                        spaceId: spaceId,
                        proposalId: proposalId,
                        body: API.SpaceMemoryProposalDecision(decision: decision)
                    ),
                    invalidating: QueryInvalidation(resources: ["chat-spaces", "spaces", "memories", "inbox"])
                )
            } catch {
                actionError = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func decideInboxApproval(item: API.InboxItem, alert: DesktopAlert, approve: Bool) {
        guard !busyIds.contains(item.id),
              let call = NotificationLogic.decisionRequest(alert, approve ? .approve : .deny),
              let client = context.store.client
        else { return }
        busyIds.insert(item.id)
        actionError = nil
        Task {
            defer { busyIds.remove(item.id) }
            do {
                try await client.send(call)
                context.store.invalidate(QueryInvalidation(resources: ["chat-spaces", "spaces", "chats", "inbox"]))
            } catch {
                actionError = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}
