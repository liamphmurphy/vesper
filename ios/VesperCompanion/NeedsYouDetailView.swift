import SwiftUI
import VesperCore

/// The detail behind a Needs You row: what the person is being asked to approve, with the
/// actions for it. It reads the item from the store, so once it is resolved (here or on the Mac)
/// the screen says so instead of offering stale actions.
struct NeedsYouDetailView: View {
    let store: NeedsYouStore
    let route: NeedsYouRoute

    var body: some View {
        Group {
            switch route {
            case .inbox(let id):
                if let item = store.items.inbox.first(where: { $0.id == id }) {
                    InboxItemDetail(store: store, item: item)
                } else { resolved }
            case .push(let id):
                if let req = store.items.pushRequests.first(where: { $0.id == id }) {
                    PushRequestDetail(store: store, request: req)
                } else { resolved }
            case .prReview(let id):
                if let review = store.items.prReviews.first(where: { $0.id == id }) {
                    NeedsYouPRReviewDetail(store: store, review: review)
                } else { resolved }
            case .mailDraft(let id):
                if let draft = store.items.mailDrafts.first(where: { $0.id == id }) {
                    MailDraftDetail(store: store, draft: draft)
                } else { resolved }
            case .calendar(let id):
                if let proposal = store.items.calendarProposals.first(where: { $0.id == id }) {
                    CalendarProposalDetail(store: store, proposal: proposal)
                } else { resolved }
            case .knowledge(let id):
                if let review = store.items.knowledgeReviews.first(where: { $0.id == id }) {
                    KnowledgeReviewDetail(store: store, review: review)
                } else { resolved }
            case .decision(let id):
                if let decision = store.items.decisions.first(where: { $0.id == id }) {
                    DecisionReviewDetail(store: store, decision: decision)
                } else { resolved }
            }
        }
        .navigationBarTitleDisplayMode(.inline)
        .alert(
            "Couldn't Finish That",
            isPresented: Binding(
                get: { store.errorMessage != nil },
                set: { if !$0 { store.errorMessage = nil } }
            )
        ) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(store.errorMessage ?? "")
        }
    }

    private var resolved: some View {
        ContentUnavailableView(
            "Taken Care Of",
            systemImage: "checkmark.circle",
            description: Text("This no longer needs you.")
        )
    }
}

/// The action buttons at the bottom of a detail: they pop back to the list once the action lands.
private struct ActionButton: View {
    let title: String
    var systemImage: String?
    var role: ButtonRole?
    var prominent = false
    let disabled: Bool
    let action: () async -> Bool

    @Environment(\.dismiss) private var dismiss
    @State private var hapticTick = 0

    var body: some View {
        Button(role: role) {
            Task {
                if await action() {
                    hapticTick += 1
                    dismiss()
                }
            }
        } label: {
            Group {
                if let systemImage {
                    Label(title, systemImage: systemImage)
                } else {
                    Text(title)
                }
            }
            .frame(maxWidth: .infinity)
        }
        .modify { button in
            if prominent {
                button.buttonStyle(.borderedProminent)
            } else {
                button.buttonStyle(.bordered)
            }
        }
        .controlSize(.large)
        .disabled(disabled)
        .sensoryFeedback(role == .destructive ? .warning : .success, trigger: hapticTick)
        .listRowInsets(EdgeInsets(top: 4, leading: 16, bottom: 4, trailing: 16))
        .listRowBackground(Color.clear)
    }
}

private extension View {
    @ViewBuilder
    func modify<Content: View>(@ViewBuilder _ transform: (Self) -> Content) -> some View {
        transform(self)
    }
}

// MARK: - Inbox

private struct InboxItemDetail: View {
    let store: NeedsYouStore
    let item: InboxItem

    @State private var replyText = ""
    @Environment(\.openURL) private var openURL

    var body: some View {
        let busy = store.busy.contains(item.id)
        let agent = item.agent?.name ?? item.agent?.handle ?? "The agent"
        List {
            Section {
                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        NeedsYouPill(text: InboxLogic.kind(item.kind).label)
                        if let spaceId = item.spaceId, !spaceId.isEmpty {
                            NeedsYouPill(text: store.spaceNamesById[spaceId] ?? "Space")
                        }
                        Spacer()
                        Text(APIDate.waited(item.createdAt))
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    Text(shWsInboxHeadline(kind: item.kind, agent: agent) ?? item.title)
                        .font(.headline)
                    if shWsInboxHeadline(kind: item.kind, agent: agent) != nil {
                        Text(item.title)
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                    }
                }
            }
            if let summary = item.summary?.trimmingCharacters(in: .whitespacesAndNewlines), !summary.isEmpty {
                Section("Details") {
                    Text(summary)
                        .textSelection(.enabled)
                }
            }
            if CompanionNeedsYouLogic.canReply(item) {
                Section("Reply to \(agent)") {
                    TextField("Your answer", text: $replyText, axis: .vertical)
                        .lineLimit(3...8)
                    ActionButton(
                        title: "Send Reply",
                        systemImage: "arrow.up.circle.fill",
                        prominent: true,
                        disabled: busy || replyText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                    ) {
                        await store.reply(item, text: replyText)
                    }
                }
            }
            Section {
                if item.kind == "budget_paused",
                   let spaceId = item.spaceId, !spaceId.isEmpty,
                   let chatId = shWsSpaceCoordBudgetPausedChatId(inboxItemId: item.id) {
                    ActionButton(
                        title: "Continue (+\(SpacesLogic.formatTokens(SpaceCoordinatorLogic.defaultContinueTokens)) tokens)",
                        systemImage: "play.fill",
                        prominent: true,
                        disabled: busy
                    ) {
                        await store.decideSpaceThreadBudget(
                            itemId: item.id,
                            spaceId: spaceId,
                            chatId: chatId,
                            body: API.SpaceThreadBudgetDecision(
                                action: .`continue`,
                                addTokens: SpaceCoordinatorLogic.defaultContinueTokens
                            )
                        )
                    }
                    ActionButton(title: "Continue Uncapped", systemImage: "infinity", disabled: busy) {
                        await store.decideSpaceThreadBudget(
                            itemId: item.id,
                            spaceId: spaceId,
                            chatId: chatId,
                            body: API.SpaceThreadBudgetDecision(action: .`continue`, uncap: true)
                        )
                    }
                    ActionButton(title: "Stop & Summarize", systemImage: "stop.circle", role: .destructive, disabled: busy) {
                        await store.decideSpaceThreadBudget(
                            itemId: item.id,
                            spaceId: spaceId,
                            chatId: chatId,
                            body: API.SpaceThreadBudgetDecision(action: .stop)
                        )
                    }
                } else if item.kind == "goal_paused",
                          let goalId = shWsInboxGoalPausedId(itemId: item.id) {
                    TextField("Optional reply to steer & resume…", text: $replyText, axis: .vertical)
                        .lineLimit(2...5)
                    ActionButton(
                        title: replyText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "Continue Goal" : "Reply & Resume Goal",
                        systemImage: "play.fill",
                        prominent: true,
                        disabled: busy
                    ) {
                        let note = replyText.trimmingCharacters(in: .whitespacesAndNewlines)
                        let body = note.isEmpty
                            ? API.GoalResolvePauseRequest(action: "retry_now")
                            : API.GoalResolvePauseRequest(action: "custom_reply", message: .value(note))
                        return await store.resolveGoalPause(itemId: item.id, goalId: goalId, body: body)
                    }
                    ActionButton(title: "Extend Budget (+4 iters, +$10)", systemImage: "plus.circle", disabled: busy) {
                        await store.resolveGoalPause(
                            itemId: item.id,
                            goalId: goalId,
                            body: API.GoalResolvePauseRequest(
                                action: "extend_budget",
                                addIterations: .value(4),
                                addSpendUsd: .value(10.0),
                                addTokens: .value(2_000_000)
                            )
                        )
                    }
                    ActionButton(title: "Accept as Done", systemImage: "checkmark.seal", disabled: busy) {
                        await store.acceptGoalDone(itemId: item.id, goalId: goalId)
                    }
                    ActionButton(title: "Stop Goal", systemImage: "stop.circle", role: .destructive, disabled: busy) {
                        await store.stopGoal(itemId: item.id, goalId: goalId)
                    }
                } else if item.kind == "space_memory_proposal",
                          let spaceId = item.spaceId, !spaceId.isEmpty,
                          let proposalId = shWsSpaceCoordMemoryProposalId(inboxItemId: item.id) {
                    ActionButton(title: "Approve Space Memory", systemImage: "checkmark", prominent: true, disabled: busy) {
                        await store.decideSpaceMemoryProposal(
                            itemId: item.id,
                            spaceId: spaceId,
                            proposalId: proposalId,
                            approve: true
                        )
                    }
                    ActionButton(title: "Reject", systemImage: "xmark", role: .destructive, disabled: busy) {
                        await store.decideSpaceMemoryProposal(
                            itemId: item.id,
                            spaceId: spaceId,
                            proposalId: proposalId,
                            approve: false
                        )
                    }
                } else if CompanionNeedsYouLogic.canDecide(item) {
                    ActionButton(title: "Approve", systemImage: "checkmark", prominent: true, disabled: busy) {
                        await store.decide(item, approve: true)
                    }
                    ActionButton(title: "Decline", systemImage: "xmark", role: .destructive, disabled: busy) {
                        await store.decide(item, approve: false)
                    }
                } else if item.kind == "connector_approval" || item.kind == "secret_approval" || item.kind == "vm_dep_approval" {
                    Text("Connector, secret, and microVM dependency approvals can only be decided in Vesper on desktop.")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }
                if let destination = CompanionNeedsYouLogic.destination(forHref: item.href) {
                    Button {
                        open(destination)
                    } label: {
                        Label(openLabel(destination), systemImage: "arrow.up.forward.square")
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.large)
                    .listRowBackground(Color.clear)
                }
                ActionButton(title: "Mark Done", systemImage: "checkmark.circle", disabled: busy) {
                    await store.markDone(item)
                }
            }
        }
        .duskScreen()
        .navigationTitle(InboxLogic.kind(item.kind).label)
    }

    private func openLabel(_ destination: CompanionNeedsYouLogic.Destination) -> String {
        switch destination {
        case .chat: "Open Chat"
        case .run: "Open Run"
        case .external: "Open on GitHub"
        }
    }

    private func open(_ destination: CompanionNeedsYouLogic.Destination) {
        switch destination {
        case .chat(let id):
            AppRouter.shared.openChat(id: id, title: item.title)
        case .run(let id):
            AppRouter.shared.openRun(id: id)
        case .external(let url):
            openURL(url)
        }
    }
}

// MARK: - Push requests

private struct PushRequestDetail: View {
    let store: NeedsYouStore
    let request: MissionPushRequest

    var body: some View {
        let busy = store.busy.contains(request.id)
        List {
            Section {
                VStack(alignment: .leading, spacing: 6) {
                    Text(request.title.isEmpty ? request.branch : request.title)
                        .font(.headline)
                    Text(enPrCrRepoName(url: request.repository))
                        .font(.subheadline.monospaced())
                        .foregroundStyle(.secondary)
                    HStack(spacing: 6) {
                        Text(request.branch)
                        if let base = request.baseBranch, !base.isEmpty {
                            Text("→ \(base)")
                        }
                        if request.draft { NeedsYouPill(text: "Draft", tint: .secondary) }
                    }
                    .font(.caption.monospaced())
                    .foregroundStyle(.secondary)
                    if let persona = request.persona?.name {
                        Text("Proposed by \(persona) in \(request.chatTitle.isEmpty ? "a chat" : request.chatTitle)")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
            }
            if !request.body.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                Section("Description") {
                    Text(request.body).textSelection(.enabled)
                }
            }
            if !request.commits.isEmpty {
                Section("Commits (\(request.commits.count))") {
                    ForEach(request.commits, id: \.sha) { commit in
                        HStack(alignment: .firstTextBaseline, spacing: 8) {
                            Text(String(commit.sha.prefix(7)))
                                .font(.caption.monospaced())
                                .foregroundStyle(.secondary)
                            Text(commit.subject)
                                .font(.subheadline)
                        }
                    }
                }
            }
            if !request.files.isEmpty {
                Section("Changed Files (\(request.files.count))") {
                    ForEach(request.files, id: \.path) { file in
                        FileChangeRow(path: file.path, additions: file.additions, deletions: file.deletions)
                    }
                }
            }
            if let report = request.gateReport, !report.checks.isEmpty {
                Section("PR Quality Gates") {
                    if let remLabel = PRGateConfigDisplay.remediationStatusLabel(for: report) {
                        Label(remLabel, systemImage: "arrow.triangle.2.circlepath")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    if report.configModified == true {
                        Label("PR modifies .vesper/gates.yaml — evaluated against base branch", systemImage: "exclamationmark.triangle.fill")
                            .font(.caption)
                            .foregroundStyle(.orange)
                    }
                    ForEach(report.checks, id: \.id) { check in
                        let iconName: String = switch check.status {
                        case .passed: "checkmark.circle.fill"
                        case .failed: "xmark.circle.fill"
                        default: "minus.circle"
                        }
                        let iconColor: Color = switch check.status {
                        case .passed: .green
                        case .failed: .red
                        default: .secondary
                        }
                        HStack(alignment: .firstTextBaseline, spacing: 8) {
                            Image(systemName: iconName)
                                .foregroundStyle(iconColor)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(check.name)
                                    .font(.subheadline)
                                if let summary = check.summary, !summary.isEmpty {
                                    Text(summary)
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                            }
                        }
                    }
                }
            }
            Section {
                let isInconclusiveEnv = PRGateConfigDisplay.isInconclusiveEnvironmentReport(request.gateReport)
                let gatesBlocked = request.gateReport?.status == .failed && request.gateReport?.requireOverride == true
                let blocksAlways = request.gateReport?.status == .failed || request.gateReport?.configModified == true || isInconclusiveEnv
                let canFixGates = PRGateConfigDisplay.canRemediateGates(request.gateReport)
                if canFixGates {
                    ActionButton(
                        title: "Fix Failed Gates",
                        systemImage: "wrench.and.screwdriver.fill",
                        prominent: true,
                        disabled: busy
                    ) {
                        await store.remediatePushGates(request)
                    }
                }
                ActionButton(
                    title: isInconclusiveEnv
                        ? "Proceed (CI Verifies)"
                        : (gatesBlocked ? "Override Gates & Push" : "Approve & Push"),
                    systemImage: isInconclusiveEnv
                        ? "exclamationmark.triangle.fill"
                        : (gatesBlocked ? "exclamationmark.shield.fill" : "arrow.up.circle.fill"),
                    prominent: !canFixGates,
                    disabled: busy
                ) {
                    await store.decidePush(request, .push, overrideGates: gatesBlocked ? true : nil)
                }
                if !blocksAlways {
                    ActionButton(title: "Always Allow This Repo", disabled: busy) {
                        await store.decidePush(request, .always)
                    }
                }
                ActionButton(title: "Deny", role: .destructive, disabled: busy) {
                    await store.decidePush(request, .deny)
                }
                Button {
                    AppRouter.shared.openChat(id: request.chatId, title: request.chatTitle.isEmpty ? "Chat" : request.chatTitle)
                } label: {
                    Label("Open Chat", systemImage: "bubble.left.and.bubble.right").frame(maxWidth: .infinity)
                }
                .buttonStyle(.bordered)
                .controlSize(.large)
                .listRowBackground(Color.clear)
            }
        }
        .duskScreen()
        .navigationTitle("Push")
    }
}

/// A file path with its added and removed line counts.
struct FileChangeRow: View {
    let path: String
    let additions: Int
    let deletions: Int

    var body: some View {
        HStack(spacing: 8) {
            Text(path)
                .font(.caption.monospaced())
                .lineLimit(2)
                .truncationMode(.head)
            Spacer()
            if additions > 0 {
                Text("+\(additions)").font(.caption.monospacedDigit()).foregroundStyle(.green)
            }
            if deletions > 0 {
                Text("−\(deletions)").font(.caption.monospacedDigit()).foregroundStyle(.red)
            }
        }
    }
}

// MARK: - Mail drafts

private struct MailDraftDetail: View {
    let store: NeedsYouStore
    let draft: MailDraft

    @State private var confirmSend = false

    var body: some View {
        let busy = store.busy.contains(draft.id)
        List {
            Section {
                LabeledContent("To", value: addresses(draft.to))
                if !draft.cc.isEmpty { LabeledContent("Cc", value: addresses(draft.cc)) }
                if !draft.bcc.isEmpty { LabeledContent("Bcc", value: addresses(draft.bcc)) }
                LabeledContent("Subject", value: draft.subject.isEmpty ? "(No subject)" : draft.subject)
            }
            if !draft.reason.isEmpty {
                Section("Why") {
                    Text(draft.reason)
                }
            }
            Section("Message") {
                Text(draft.bodyText.isEmpty ? "(Empty message)" : draft.bodyText)
                    .textSelection(.enabled)
            }
            Section {
                Button {
                    confirmSend = true
                } label: {
                    Label("Send Now", systemImage: "paperplane.fill").frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .disabled(busy || draft.to.isEmpty)
                .listRowBackground(Color.clear)
                ActionButton(title: "Save to Mail Drafts", systemImage: "tray.and.arrow.down", disabled: busy) {
                    await store.approveDraft(draft, mode: "imap_draft")
                }
                ActionButton(title: "Discard", role: .destructive, disabled: busy) {
                    await store.rejectDraft(draft)
                }
            }
        }
        .duskScreen()
        .navigationTitle(draft.inReplyTo.isEmpty ? "Mail Draft" : "Mail Reply")
        .confirmationDialog(
            "Send this email now?",
            isPresented: $confirmSend,
            titleVisibility: .visible
        ) {
            SendConfirmButton(store: store, draft: draft)
        } message: {
            Text("It goes to \(addresses(draft.to + draft.cc + draft.bcc)) right away and can't be unsent.")
        }
    }

    private func addresses(_ list: [String]) -> String {
        list.isEmpty ? "(No recipients)" : peCompFormatAddressList(addrs: list)
    }
}

/// The confirmation dialog's Send button; it pops the detail once the mail is sent.
private struct SendConfirmButton: View {
    let store: NeedsYouStore
    let draft: MailDraft
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        Button("Send", role: .destructive) {
            Task {
                if await store.approveDraft(draft, mode: "send") { dismiss() }
            }
        }
    }
}

// MARK: - Calendar proposals

private struct CalendarProposalDetail: View {
    let store: NeedsYouStore
    let proposal: CalendarProposal

    var body: some View {
        let busy = store.busy.contains(proposal.id)
        let summary = CalendarLogic.proposalSummary(proposal)
        List {
            Section {
                VStack(alignment: .leading, spacing: 6) {
                    NeedsYouPill(text: NeedsYouFormat.proposalKindLabel(proposal.kind))
                    Text(summary.title).font(.headline)
                    if !summary.detail.isEmpty {
                        Text(summary.detail)
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                    }
                }
            }
            let extras = details
            if !extras.isEmpty {
                Section("Details") {
                    ForEach(Array(extras.enumerated()), id: \.offset) { _, row in
                        LabeledContent(row.label, value: row.value)
                    }
                }
            }
            if !proposal.reason.isEmpty {
                Section("Why") {
                    Text(proposal.reason)
                }
            }
            Section {
                ActionButton(title: "Approve", systemImage: "checkmark", prominent: true, disabled: busy) {
                    await store.decideProposal(proposal, approve: true)
                }
                ActionButton(title: "Decline", systemImage: "xmark", role: .destructive, disabled: busy) {
                    await store.decideProposal(proposal, approve: false)
                }
            }
        }
        .duskScreen()
        .navigationTitle("Calendar")
    }

    /// Fields the summary line leaves out, as the persona proposed them.
    private var details: [(label: String, value: String)] {
        [("Location", "location"), ("Notes", "description"), ("Notes", "notes")].compactMap { label, key in
            guard let value = proposal.payload[key]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines),
                  !value.isEmpty else { return nil }
            return (label, value)
        }
    }
}

// MARK: - Knowledge reviews

private struct KnowledgeReviewDetail: View {
    let store: NeedsYouStore
    let review: PendingKnowledgeReview

    var body: some View {
        let busy = store.busy.contains(review.id)
        List {
            Section {
                VStack(alignment: .leading, spacing: 6) {
                    Text(review.pageTitle.isEmpty ? review.pagePath : review.pageTitle).font(.headline)
                    if !review.pagePath.isEmpty {
                        Text(review.pagePath)
                            .font(.caption.monospaced())
                            .foregroundStyle(.secondary)
                    }
                    if !review.note.isEmpty {
                        Text(review.note).font(.subheadline)
                    }
                }
                Button {
                    AppRouter.shared.openKnowledgePage(id: review.pageId)
                } label: {
                    Label("Open Page", systemImage: "doc.text")
                }
            }
            if !review.changes.isEmpty {
                Section("Changes") {
                    ForEach(Array(review.changes.enumerated()), id: \.offset) { offset, change in
                        changeRow(change, index: change.index ?? offset, busy: busy)
                    }
                }
            }
            Section {
                ActionButton(title: review.pendingChangeIndices.isEmpty ? "Accept" : "Accept All", systemImage: "checkmark", prominent: true, disabled: busy) {
                    await store.resolveKnowledge(review, accept: true)
                }
                ActionButton(title: review.pendingChangeIndices.isEmpty ? "Reject" : "Reject All", systemImage: "xmark", role: .destructive, disabled: busy) {
                    await store.resolveKnowledge(review, accept: false)
                }
            }
        }
        .duskScreen()
        .navigationTitle(review.state == "suggested" ? "Suggestion" : "Page Review")
    }

    @ViewBuilder
    private func changeRow(_ change: KnowledgePageChange, index: Int, busy: Bool) -> some View {
        let pending = (change.state ?? "pending").lowercased() == "pending"
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                NeedsYouPill(text: change.kind ?? "edit", tint: pending ? .orange : .green)
                if !pending, let state = change.state {
                    Text(state.capitalized).font(.caption).foregroundStyle(.secondary)
                }
                Spacer()
            }
            if let why = change.why, !why.isEmpty {
                Text(why).font(.caption).foregroundStyle(.secondary)
            }
            if let before = change.before, !before.isEmpty {
                Text("− \(before)")
                    .font(.callout)
                    .foregroundStyle(.red)
                    .textSelection(.enabled)
            }
            if let after = change.after, !after.isEmpty {
                Text("+ \(after)")
                    .font(.callout)
                    .foregroundStyle(.green)
                    .textSelection(.enabled)
            }
            if pending {
                HStack {
                    Button("Accept") {
                        Task { await store.resolveKnowledgeChange(review, index: index, accept: true) }
                    }
                    .buttonStyle(.borderedProminent)
                    Button("Reject", role: .destructive) {
                        Task { await store.resolveKnowledgeChange(review, index: index, accept: false) }
                    }
                    .buttonStyle(.bordered)
                }
                .controlSize(.small)
                .disabled(busy)
            }
        }
        .padding(.vertical, 2)
    }
}

// MARK: - Decision reviews

private struct DecisionReviewDetail: View {
    let store: NeedsYouStore
    let decision: WarRoomDecisionEntry

    @State private var outcome: WarRoomOutcome = .succeeded
    @State private var notes = ""

    var body: some View {
        let busy = store.busy.contains(decision.id)
        List {
            Section {
                VStack(alignment: .leading, spacing: 6) {
                    Text(decision.title).font(.headline)
                    if !decision.decisionSummary.isEmpty {
                        Text(decision.decisionSummary).font(.subheadline)
                    }
                }
                if !decision.chosenOption.isEmpty {
                    LabeledContent("Chose", value: decision.chosenOption)
                }
                LabeledContent("Confidence", value: "\(decision.confidencePct)%")
                if let due = APIDate.parse(decision.reviewDueAt) {
                    LabeledContent("Review due") {
                        Text(due, format: .dateTime.month().day().year())
                    }
                }
            }
            if !decision.killCriteria.isEmpty {
                Section("Kill Criteria") {
                    Text(decision.killCriteria)
                }
            }
            if !decision.alternatives.isEmpty {
                Section("Alternatives Considered") {
                    ForEach(decision.alternatives, id: \.option) { alt in
                        VStack(alignment: .leading, spacing: 2) {
                            Text(alt.option).font(.subheadline.weight(.medium))
                            if !alt.reason.isEmpty {
                                Text(alt.reason).font(.caption).foregroundStyle(.secondary)
                            }
                        }
                    }
                }
            }
            if !decision.dissentSummary.isEmpty {
                Section("Dissent") {
                    Text(decision.dissentSummary)
                }
            }
            Section("How Did It Turn Out?") {
                Picker("Outcome", selection: $outcome) {
                    ForEach(WarRoomOutcome.allCases, id: \.self) { option in
                        Text(option.label).tag(option)
                    }
                }
                .pickerStyle(.segmented)
                TextField("Notes (optional)", text: $notes, axis: .vertical)
                    .lineLimit(2...6)
                ActionButton(title: "Record Outcome", systemImage: "checkmark.seal", prominent: true, disabled: busy) {
                    await store.recordOutcome(decision, outcome: outcome, notes: notes)
                }
            }
        }
        .duskScreen()
        .navigationTitle("Decision Review")
    }
}
