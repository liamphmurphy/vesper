import AppKit
import SwiftUI
import VesperCore

/// Tracks the exact `QueryStore` SSE observations active for `PRWorkbenchScreen` across
/// scope changes and `/prs` <-> `/prs/:owner/:repo/:number` navigation (which share a host group).
@MainActor
struct PRWorkbenchObservationTracker {
    private(set) var observedKeys: [QueryKey] = []

    mutating func sync(
        scope: PRQueueScope,
        target: PRWorkbenchScreen.PRTarget?,
        in store: QueryStore
    ) {
        let listReq = PRWorkbenchAPI.listPRs(scope: scope.apiScope, refresh: false)
        let detailReq = target.map {
            PRWorkbenchAPI.getPRDetail(owner: $0.owner, repo: $0.repo, number: $0.number)
        }

        var desiredKeys = [listReq.key]
        if let detailReq {
            desiredKeys.append(detailReq.key)
        }

        guard desiredKeys != observedKeys else { return }

        let previousSet = Set(observedKeys)
        let desiredSet = Set(desiredKeys)

        if !previousSet.contains(listReq.key) {
            store.observe(listReq)
        }
        if let detailReq, !previousSet.contains(detailReq.key) {
            store.observe(detailReq)
        }
        for key in observedKeys where !desiredSet.contains(key) {
            store.stopObserving(key)
        }

        observedKeys = desiredKeys
    }

    mutating func stopAll(in store: QueryStore) {
        for key in observedKeys {
            store.stopObserving(key)
        }
        observedKeys = []
    }
}

/// Native PR Review Workbench screen handling both:
/// - `/prs` (PR queue & hub)
/// - `/prs/:owner/:repo/:number` (a one-file-at-a-time focus reader in the guide's riskiest-first
///   order, with 4-angle AI pre-review, gated review submission, CI check logs and the closed-loop
///   Fix-CI/Review launcher in header popovers, and the persona-proposed review approval strip)
struct PRWorkbenchScreen: View {
    @Environment(NativeScreenContext.self) var context
    @Environment(\.vesperTheme) var theme

    var initialOwner: String?
    var initialRepo: String?
    var initialNumber: Int?

    // Queue state
    @State var scope: PRQueueScope = .all
    @State var searchQuery = ""
    @State var forceRefreshToken = 0

    // Workbench detail state
    @State var selectedFilePath: String? = nil
    @State var focusedLocation: JumpLocation? = nil
    @State private var showCommitsPopover = false
    @State var showPRDescription = false
    @State var openPanel: Panel? = nil
    @AppStorage("prWorkbench.diffMode") var diffModeRaw = PRDiffView.Mode.unified.rawValue
    @AppStorage("prWorkbench.mergeMethod") var lastMergeMethod = "squash"
    /// The change (`PRDiffReadingLogic.changeStops`) J and K last moved to in the open file.
    @State var changeIndex: Int? = nil
    @State var commentRequest: PRDiffView.CommentRequest? = nil
    @State var diffAreaWidth: CGFloat = 0
    @FocusState var readerFocused: Bool

    // Review composer state
    @State var draftEvent = "COMMENT"
    @State var draftBody = ""
    @State var syncedDraftReviewId: String? = nil
    @State var savingDraft = false
    @State var submittingReview = false
    @State var pendingSubmitConfirm: SubmitConfirmation? = nil

    // Merge
    @State var mergeMethod: String? = nil
    @State var merging = false
    @State var pendingMerge: MergeConfirmation? = nil

    // Persona-proposed review expansion
    @State private var expandedPendingReviewIds: Set<String> = []

    // Pre-review state
    @State var selectedAngles: Set<String> = Set(PRWorkbenchLogic.defaultAngles)
    @State var runningPreReview = false

    // Checks & logs state
    @State var selectedCheckId: Int64? = nil
    @State var checkLogsById: [Int64: PRCheckRunLog] = [:]
    @State var loadingCheckLogId: Int64? = nil
    @State var checkLogError: String? = nil

    // Expanded diff context file-content cache, keyed by "\(ref):\(path)"
    @State var fileContentsByKey: [String: PRFileContent] = [:]

    // Fix loop state
    @State var fixLoopMode: FixLoopMode = .all
    @State var fixLoopExtra = ""
    @State var launchingFixLoop = false
    @State var lastFixLoopResult: PRFixLoopResponse? = nil

    // Guided review
    @State var currentStopId: String? = nil
    @State var markingViewed: Set<String> = []

    // Transient error banner
    @State var actionError: String? = nil

    // Live SSE query observation tracker
    @State private var observationTracker = PRWorkbenchObservationTracker()

    static func userFacingErrorMessage(_ error: Error) -> String {
        (error as? APIError)?.userMessage ?? error.localizedDescription
    }

    struct PRTarget: Equatable {
        var owner: String
        var repo: String
        var number: Int
        var key: String { "\(owner)/\(repo)#\(number)" }
    }

    struct JumpLocation: Equatable {
        var path: String
        /// 0 opens the file at its top.
        var line: Int
        /// `"RIGHT"` for a line of the new file, `"LEFT"` for a removed one.
        var side: String = "RIGHT"
        var token: UUID = UUID()
    }

    struct SubmitConfirmation: Identifiable {
        let id = UUID()
        let reviewId: String
        let event: String
        let body: String
        let commitId: String
        let commentCount: Int
        let isPersonaProposal: Bool
    }

    /// The header popover that's open.
    enum Panel {
        case review
        case checks
        case preReview
        case merge
    }

    enum FixLoopMode: String, CaseIterable, Identifiable {
        case all
        case ci
        case review

        var id: String { rawValue }
        var label: String {
            switch self {
            case .all: "All Feedback"
            case .ci: "CI Failures Only"
            case .review: "Review Threads Only"
            }
        }
    }

    var activeTarget: PRTarget? {
        let owner = context.match.params["owner"] ?? initialOwner
        let repo = context.match.params["repo"] ?? initialRepo
        let number: Int? = {
            if let raw = context.match.params["number"], let parsed = Int(raw), parsed > 0 {
                return parsed
            }
            if let initialNumber, initialNumber > 0 {
                return initialNumber
            }
            return nil
        }()
        guard let owner, !owner.isEmpty, let repo, !repo.isEmpty, let number else { return nil }
        return PRTarget(owner: owner, repo: repo, number: number)
    }

    var listRequest: APIRequest<WorkbenchPRFeed> {
        PRWorkbenchAPI.listPRs(scope: scope.apiScope, refresh: false)
    }

    func detailRequest(for target: PRTarget) -> APIRequest<PRDetailEnvelope> {
        PRWorkbenchAPI.getPRDetail(owner: target.owner, repo: target.repo, number: target.number)
    }

    var body: some View {
        let p = theme.palette
        let listEntry = context.store.entry(listRequest)
        let feed = listEntry.data
        let detailEntry = activeTarget.map { context.store.entry(detailRequest(for: $0)) }
        let envelope = detailEntry?.data
        let currentChrome = buildChrome(feed: feed, envelope: envelope)
        let queueItems = PRWorkbenchLogic.filterAndSort(feed?.items ?? [], scope: scope, search: searchQuery)
        let detailFiles = envelope?.pr.files ?? []
        let findTexts: [String] = activeTarget == nil
            ? queueItems.map(Self.prQueueFindText)
            : detailFiles.map { "\($0.filename) \($0.patch)" }

        Group {
            if let target = activeTarget {
                workbenchDetailView(target: target, entry: detailEntry, p: p)
            } else {
                queueHubView(entry: listEntry, p: p)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(p.background)
        .onChange(of: findTexts, initial: true) { _, next in
            context.find.texts = next
        }
        .onChange(of: context.find.current) { _, idx in
            guard let idx, activeTarget != nil, idx < detailFiles.count else { return }
            selectFile(detailFiles[idx].filename)
        }
        .onChange(of: currentChrome, initial: true) { _, next in
            context.chrome = next
        }
        .task(id: "\(scope.apiScope)|\(activeTarget?.key ?? "queue")") {
            observationTracker.sync(scope: scope, target: activeTarget, in: context.store)
        }
        .task(id: "\(scope.apiScope)|\(forceRefreshToken)") {
            context.store.load(listRequest)
        }
        .task(id: "\(activeTarget?.key ?? "queue")|\(forceRefreshToken)") {
            guard let target = activeTarget else { return }
            context.store.load(detailRequest(for: target))
        }
        .task(id: "\(activeTarget?.key ?? "queue")|\(envelope.map { PRMergeLogic.shouldPoll($0.pr) } ?? false)") {
            // GitHub doesn't tell Vesper when CI moves, so refetch while it's still running.
            guard let target = activeTarget, let envelope, PRMergeLogic.shouldPoll(envelope.pr) else { return }
            while !Task.isCancelled {
                try? await Task.sleep(for: PRMergeLogic.pollInterval)
                guard !Task.isCancelled else { return }
                context.store.invalidate(PRWorkbenchAPI.detailInvalidation(owner: target.owner, repo: target.repo, number: target.number))
            }
        }
        .onChange(of: activeTarget?.key) { _, _ in
            selectedFilePath = nil
            focusedLocation = nil
            selectedCheckId = nil
            checkLogsById = [:]
            checkLogError = nil
            fileContentsByKey = [:]
            lastFixLoopResult = nil
            syncedDraftReviewId = nil
            actionError = nil
            currentStopId = nil
            changeIndex = nil
            commentRequest = nil
            openPanel = nil
            markingViewed = []
            mergeMethod = nil
            pendingMerge = nil
        }
        .onChange(of: envelope?.activeReview.draft?.id) { _, _ in
            syncDraftFields(from: envelope?.activeReview.draft)
        }
        .onAppear {
            observationTracker.sync(scope: scope, target: activeTarget, in: context.store)
            context.chrome = currentChrome
            context.onCommand = { command in
                handleCommand(command)
            }
            syncDraftFields(from: envelope?.activeReview.draft)
        }
        .onDisappear {
            context.onCommand = nil
            context.find.texts = []
            observationTracker.stopAll(in: context.store)
        }
        .alert(
            pendingSubmitConfirm?.isPersonaProposal == true
                ? "Approve & Submit Persona Review to GitHub?"
                : "Submit Review to GitHub?",
            isPresented: Binding(
                get: { pendingSubmitConfirm != nil },
                set: { if !$0 { pendingSubmitConfirm = nil } }
            ),
            presenting: pendingSubmitConfirm
        ) { confirm in
            Button("Cancel", role: .cancel) {
                pendingSubmitConfirm = nil
            }
            Button("Submit \(PRWorkbenchLogic.reviewEventLabel(confirm.event))") {
                Task {
                    await executeReviewSubmit(confirm)
                }
            }
        } message: { confirm in
            Text(
                "This will post a \(PRWorkbenchLogic.reviewEventLabel(confirm.event)) review with \(confirm.commentCount) inline \(confirm.commentCount == 1 ? "comment" : "comments") to GitHub."
            )
        }
    }

    // MARK: - Chrome & Sidebar Commands

    private func buildChrome(feed: WorkbenchPRFeed?, envelope: PRDetailEnvelope?) -> NativeChrome {
        let items = feed?.items ?? []
        if let pr = envelope?.pr {
            let nav = PRWorkbenchNav.navModel(
                items: items,
                scope: scope,
                search: searchQuery,
                selectedPR: pr,
                activeComments: envelope?.activeReview.comments ?? [],
                selectedFilePath: readerPath(pr.files, guide: envelope?.guide),
                guide: envelope?.guide
            )
            return NativeChrome(
                title: "\(pr.repository)#\(pr.number)",
                subtitle: pr.title,
                toolbarItems: [
                    ShellToolbarItem(
                        id: "pr.refresh",
                        label: "Refresh",
                        icon: "refresh",
                        kind: .button
                    ),
                ],
                navigator: nav
            )
        }

        let visibleCount = PRWorkbenchLogic.filterAndSort(items, scope: scope, search: searchQuery).count
        let nav = PRWorkbenchNav.navModel(
            items: items,
            scope: scope,
            search: searchQuery
        )
        return NativeChrome(
            title: "PR Workbench",
            subtitle: visibleCount > 0 ? "\(visibleCount) open pull \(visibleCount == 1 ? "request" : "requests")" : "GitHub Pull Requests",
            toolbarItems: [
                ShellToolbarItem(id: "pr.refresh", label: "Refresh", icon: "refresh", kind: .button, showsLabel: true),
            ],
            navigator: nav
        )
    }

    private func handleCommand(_ command: NativeCommand) {
        if case .toolbarAction(let itemId, _) = command {
            switch itemId {
            case "pr.refresh":
                Task { await refreshActiveData() }
            default:
                break
            }
            return
        }

        guard let action = PRWorkbenchNav.navAction(for: command) else { return }
        switch action {
        case .selectScope(let next):
            scope = next
        case .updateSearch(let text):
            searchQuery = text
        case .refresh:
            Task { await refreshActiveData() }
        case .backToQueue:
            context.navigate("/prs")
        case .openPR(let owner, let repo, let number, let newTab):
            let path = PRWorkbenchLogic.prRoutePath(owner: owner, repo: repo, number: number)
            if newTab {
                context.openInNewTab(path)
            } else {
                context.navigate(path)
            }
        case .selectFile(let path):
            selectFile(path)
        }
    }

    // MARK: - Workbench Detail View (`/prs/:owner/:repo/:number`)

    @ViewBuilder
    private func workbenchDetailView(
        target: PRTarget,
        entry: QueryEntry<PRDetailEnvelope>?,
        p: NativePalette
    ) -> some View {
        if let error = entry?.error, entry?.data == nil {
            QueryErrorView(message: error.userMessage) {
                context.store.load(detailRequest(for: target))
            }
        } else if entry?.isFetching == true && entry?.data == nil {
            VStack(spacing: 12) {
                SkeletonBar(height: 52)
                SkeletonBar(height: 220)
                SkeletonBar(height: 220)
                Spacer()
            }
            .padding(20)
        } else if let envelope = entry?.data {
            let pr = envelope.pr
            let active = envelope.activeReview

            VStack(spacing: 0) {
                workbenchHeaderBar(target: target, pr: pr, envelope: envelope, p: p)
                Divider().overlay(p.border)

                if let actionError {
                    HStack(spacing: 8) {
                        Image(systemName: "exclamationmark.triangle.fill")
                            .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                        Text(actionError)
                            .font(.system(size: 12))
                            .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                        Spacer()
                        Button("Dismiss") { self.actionError = nil }
                            .buttonStyle(.borderless)
                            .font(.system(size: 11))
                    }
                    .padding(.horizontal, 16)
                    .padding(.vertical, 8)
                    .background(theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.1)))
                    Divider().overlay(p.border)
                }

                if !active.pendingReviews.isEmpty {
                    personaApprovalStrip(target: target, pr: pr, active: active, p: p)
                    Divider().overlay(p.border)
                }

                if let fix = lastFixLoopResult {
                    fixLoopLaunchedBanner(fix, p: p)
                    Divider().overlay(p.border)
                }

                focusReader(target: target, pr: pr, active: active, guide: envelope.guide, p: p)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        } else {
            VStack(spacing: 8) {
                ProgressView()
                Text("Loading pull request\u{2026}")
                    .font(.system(size: 12))
                    .foregroundStyle(p.secondaryText)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    // MARK: - Workbench Top Bar

    private func workbenchHeaderBar(
        target: PRTarget,
        pr: PRDetail,
        envelope: PRDetailEnvelope,
        p: NativePalette
    ) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Button {
                    context.navigate("/prs")
                } label: {
                    Image(systemName: "chevron.left")
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(p.secondaryText)
                        .frame(width: 24, height: 24)
                        .background(p.background, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))
                }
                .buttonStyle(.plain)
                .help("Back to PR Queue")

                TonePill(label: prStateLabel(pr), tone: prStateTone(pr))

                Text(pr.title)
                    .font(.system(size: 14, weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)

                Text("#\(pr.number)")
                    .font(.system(size: 13, weight: .medium, design: .monospaced))
                    .foregroundStyle(p.tertiaryText)

                Spacer(minLength: 8)

                headerActions(target: target, pr: pr, envelope: envelope, p: p)
            }

            // Metadata sub-row: branch badge, diffstats, commits, linked chat, description, guide progress
            HStack(spacing: 10) {
                HStack(spacing: 4) {
                    Image(systemName: "arrow.triangle.branch")
                        .font(.system(size: 10))
                    Text("\(pr.headRef) \u{2192} \(pr.baseRef)")
                        .font(.system(size: 11, design: .monospaced))
                        .lineLimit(1)
                }
                .foregroundStyle(p.secondaryText)
                .padding(.horizontal, 8)
                .padding(.vertical, 3)
                .background(p.background, in: Capsule())
                .overlay(Capsule().stroke(p.border))

                Text("by @\(pr.authorLogin)")
                    .font(.system(size: 11))
                    .foregroundStyle(p.secondaryText)

                HStack(spacing: 4) {
                    Text("+\(pr.additions)")
                        .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                    Text("-\(pr.deletions)")
                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    Text("(\(pr.files.count) \(pr.files.count == 1 ? "file" : "files"))")
                        .foregroundStyle(p.tertiaryText)
                }
                .font(.system(size: 11, weight: .medium, design: .monospaced))

                if !pr.commits.isEmpty {
                    Button {
                        showCommitsPopover.toggle()
                    } label: {
                        HStack(spacing: 4) {
                            Image(systemName: "point.3.connected.trianglepath.dotted")
                                .font(.system(size: 10))
                            Text("\(pr.commits.count) \(pr.commits.count == 1 ? "commit" : "commits")")
                                .font(.system(size: 11))
                        }
                        .foregroundStyle(p.secondaryText)
                    }
                    .buttonStyle(.plain)
                    .popover(isPresented: $showCommitsPopover) {
                        commitsPopover(commits: pr.commits, p: p)
                    }
                }

                if let linked = envelope.linkedPushRequest, !linked.chatId.isEmpty {
                    Button {
                        context.navigate("/chats/\(linked.chatId)")
                    } label: {
                        HStack(spacing: 4) {
                            Image(systemName: "bubble.left.and.text.bubble.right")
                                .font(.system(size: 10))
                            Text("Linked Chat")
                                .font(.system(size: 11, weight: .medium))
                        }
                        .foregroundStyle(p.accent)
                    }
                    .buttonStyle(.plain)
                }

                if !pr.body.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    Button {
                        showPRDescription.toggle()
                    } label: {
                        HStack(spacing: 4) {
                            Image(systemName: "text.alignleft")
                                .font(.system(size: 10))
                            Text("Description")
                                .font(.system(size: 11))
                        }
                        .foregroundStyle(p.secondaryText)
                    }
                    .buttonStyle(.plain)
                    .popover(isPresented: $showPRDescription) {
                        ScrollView {
                            Text(pr.body)
                                .font(.system(size: 12))
                                .foregroundStyle(p.text)
                                .textSelection(.enabled)
                                .fixedSize(horizontal: false, vertical: true)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .padding(14)
                        }
                        .frame(width: 460)
                        .frame(maxHeight: 420)
                    }
                }

                Spacer()

                if let guide = envelope.guide {
                    Text(PRGuideLogic.progressLine(guide.summary))
                        .font(.system(size: 11))
                        .foregroundStyle(p.tertiaryText)
                        .lineLimit(1)
                }
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
        .background(p.surface)
    }

    private func commitsPopover(commits: [PRCommit], p: NativePalette) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 8) {
                Text("Commits (\(commits.count))")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(p.text)
                ForEach(commits) { commit in
                    VStack(alignment: .leading, spacing: 2) {
                        HStack(spacing: 6) {
                            Text(String(commit.sha.prefix(7)))
                                .font(.system(size: 11, weight: .semibold, design: .monospaced))
                                .foregroundStyle(p.accent)
                            Text(commit.author)
                                .font(.system(size: 11))
                                .foregroundStyle(p.secondaryText)
                            Spacer()
                            if !commit.date.isEmpty {
                                Text(APIDate.waited(commit.date))
                                    .font(.system(size: 10))
                                    .foregroundStyle(p.tertiaryText)
                            }
                        }
                        Text(commit.message.components(separatedBy: "\n").first ?? commit.message)
                            .font(.system(size: 12))
                            .foregroundStyle(p.text)
                            .lineLimit(2)
                    }
                    .padding(.vertical, 3)
                }
            }
            .padding(12)
        }
        .frame(width: 360)
        .frame(maxHeight: 300)
    }

    // MARK: - Persona-Proposed Review Approval Strip

    private func personaApprovalStrip(
        target: PRTarget,
        pr: PRDetail,
        active: PRActiveReviewState,
        p: NativePalette
    ) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(active.pendingReviews) { rev in
                let revComments = active.comments.filter { $0.reviewId == rev.id && ($0.status == "draft" || $0.status == "promoted") }
                let isExpanded = expandedPendingReviewIds.contains(rev.id)

                VStack(alignment: .leading, spacing: 8) {
                    HStack(spacing: 10) {
                        Image(systemName: "person.badge.shield.checkmark.fill")
                            .font(.system(size: 15))
                            .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))

                        VStack(alignment: .leading, spacing: 2) {
                            HStack(spacing: 6) {
                                Text("Persona Proposed Review")
                                    .font(.system(size: 12, weight: .semibold))
                                    .foregroundStyle(p.text)
                                TonePill(label: PRWorkbenchLogic.reviewEventLabel(rev.draftEvent), tone: "human")
                                Text("\(revComments.count) inline \(revComments.count == 1 ? "comment" : "comments")")
                                    .font(.system(size: 11))
                                    .foregroundStyle(p.secondaryText)
                            }
                            if !rev.draftBody.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                                Text(rev.draftBody)
                                    .font(.system(size: 12))
                                    .foregroundStyle(p.secondaryText)
                                    .lineLimit(isExpanded ? nil : 2)
                            }
                        }

                        Spacer(minLength: 8)

                        if !revComments.isEmpty {
                            Button(isExpanded ? "Hide Comments" : "Inspect Comments") {
                                if isExpanded {
                                    expandedPendingReviewIds.remove(rev.id)
                                } else {
                                    expandedPendingReviewIds.insert(rev.id)
                                }
                            }
                            .buttonStyle(.vesper(.outline))
                            .controlSize(.small)
                        }

                        Button("Reject") {
                            Task { await rejectReview(target: target, reviewId: rev.id) }
                        }
                        .buttonStyle(.vesper(.danger))
                        .controlSize(.small)
                        .disabled(submittingReview)

                        Button("Approve & Submit to GitHub") {
                            pendingSubmitConfirm = SubmitConfirmation(
                                reviewId: rev.id,
                                event: rev.draftEvent,
                                body: rev.draftBody,
                                commitId: pr.headSha,
                                commentCount: revComments.count,
                                isPersonaProposal: true
                            )
                        }
                        .buttonStyle(.vesper(.approve))
                        .controlSize(.small)
                        .disabled(submittingReview)
                    }

                    if isExpanded && !revComments.isEmpty {
                        VStack(alignment: .leading, spacing: 6) {
                            ForEach(revComments) { c in
                                Button {
                                    jumpTo(path: c.path, line: c.line)
                                } label: {
                                    HStack(alignment: .top, spacing: 8) {
                                        Text("\(ChatCodeReviewLogic.baseName(c.path)):\(c.line)")
                                            .font(.system(size: 11, weight: .semibold, design: .monospaced))
                                            .foregroundStyle(p.accent)
                                        Text(c.body)
                                            .font(.system(size: 11))
                                            .foregroundStyle(p.text)
                                            .lineLimit(2)
                                            .frame(maxWidth: .infinity, alignment: .leading)
                                    }
                                    .padding(6)
                                    .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                                }
                                .buttonStyle(.plain)
                            }
                        }
                    }
                }
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
        .background(theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.11)))
    }

    private func fixLoopLaunchedBanner(_ fix: PRFixLoopResponse, p: NativePalette) -> some View {
        HStack(spacing: 10) {
            Image(systemName: "bolt.circle.fill")
                .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
            Text("Autonomous fix loop started on `\(fix.branch)` (\(fix.failingChecks) failing checks, \(fix.unresolvedThreads) unresolved threads).")
                .font(.system(size: 12, weight: .medium))
                .foregroundStyle(p.text)
            Spacer()
            Button("Open Coding Chat") {
                context.navigate("/chats/\(fix.chatId)")
            }
            .buttonStyle(.vesper(.primary))
            .controlSize(.small)
            Button {
                lastFixLoopResult = nil
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 11))
                    .foregroundStyle(p.tertiaryText)
            }
            .buttonStyle(.plain)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 8)
        .background(theme.swiftUIColor("pill-done-bg", fallback: Color.green.opacity(0.1)))
    }
}
