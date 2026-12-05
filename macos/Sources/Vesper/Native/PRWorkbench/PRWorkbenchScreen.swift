import AppKit
import SwiftUI
import VesperCore

/// Native PR Review Workbench screen handling both:
/// - `/prs` (PR queue & hub)
/// - `/prs/:owner/:repo/:number` (full diff workbench, 4-angle AI pre-review, gated review submission,
///   CI check logs, persona-proposed review approval strip, and closed-loop Fix-CI/Review launcher)
struct PRWorkbenchScreen: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    var initialOwner: String?
    var initialRepo: String?
    var initialNumber: Int?

    // Queue state
    @State private var scope: PRQueueScope = .all
    @State private var searchQuery = ""
    @State private var forceRefreshToken = 0

    // Workbench detail state
    @State private var selectedFilePath: String?
    @State private var focusedLocation: JumpLocation?
    @State private var showInspector = true
    @State private var inspectorTab: InspectorTab = .guide
    @State private var showCommitsPopover = false
    @State private var showPRDescription = false

    // Review composer state
    @State private var draftEvent = "COMMENT"
    @State private var draftBody = ""
    @State private var syncedDraftReviewId: String?
    @State private var savingDraft = false
    @State private var submittingReview = false
    @State private var pendingSubmitConfirm: SubmitConfirmation?

    // Persona-proposed review expansion
    @State private var expandedPendingReviewIds: Set<String> = []

    // Pre-review state
    @State private var selectedAngles: Set<String> = Set(PRWorkbenchLogic.defaultAngles)
    @State private var runningPreReview = false

    // Checks & logs state
    @State private var selectedCheckId: Int64?
    @State private var checkLogsById: [Int64: PRCheckRunLog] = [:]
    @State private var loadingCheckLogId: Int64?
    @State private var checkLogError: String?

    // Fix loop state
    @State private var fixLoopMode: FixLoopMode = .all
    @State private var fixLoopExtra = ""
    @State private var launchingFixLoop = false
    @State private var lastFixLoopResult: PRFixLoopResponse?

    // Guided review
    @State private var currentStopId: String?
    /// Files the reviewer folded or unfolded by hand, overriding the guide's default.
    @State private var foldOverrides: [String: Bool] = [:]
    @State private var markingViewed: Set<String> = []

    // Transient error banner
    @State private var actionError: String?

    private struct PRTarget: Equatable {
        var owner: String
        var repo: String
        var number: Int
        var key: String { "\(owner)/\(repo)#\(number)" }
    }

    private struct JumpLocation: Equatable {
        var path: String
        var line: Int
        var token: UUID = UUID()
    }

    private struct SubmitConfirmation: Identifiable {
        let id = UUID()
        let reviewId: String
        let event: String
        let body: String
        let commitId: String
        let commentCount: Int
        let isPersonaProposal: Bool
    }

    private enum InspectorTab: String, CaseIterable, Identifiable {
        case guide
        case review
        case checks
        case preReview

        var id: String { rawValue }
        var label: String {
            switch self {
            case .guide: "Guide"
            case .review: "Review"
            case .checks: "Checks"
            case .preReview: "Pre-Review"
            }
        }
    }

    private enum FixLoopMode: String, CaseIterable, Identifiable {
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

    private var activeTarget: PRTarget? {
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

    private var listRequest: APIRequest<WorkbenchPRFeed> {
        PRWorkbenchAPI.listPRs(scope: scope.apiScope, refresh: false)
    }

    private func detailRequest(for target: PRTarget) -> APIRequest<PRDetailEnvelope> {
        PRWorkbenchAPI.getPRDetail(owner: target.owner, repo: target.repo, number: target.number)
    }

    var body: some View {
        let p = theme.palette
        let listEntry = context.store.entry(listRequest)
        let feed = listEntry.data
        let detailEntry = activeTarget.map { context.store.entry(detailRequest(for: $0)) }
        let envelope = detailEntry?.data
        let currentChrome = buildChrome(feed: feed, envelope: envelope)

        Group {
            if let target = activeTarget {
                workbenchDetailView(target: target, entry: detailEntry, p: p)
            } else {
                queueHubView(entry: listEntry, p: p)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(p.background)
        .onChange(of: currentChrome, initial: true) { _, next in
            context.chrome = next
        }
        .task(id: "\(scope.apiScope)|\(forceRefreshToken)") {
            context.store.load(listRequest)
        }
        .task(id: "\(activeTarget?.key ?? "queue")|\(forceRefreshToken)") {
            guard let target = activeTarget else { return }
            context.store.load(detailRequest(for: target))
        }
        .onChange(of: activeTarget?.key) { _, _ in
            selectedFilePath = nil
            focusedLocation = nil
            selectedCheckId = nil
            checkLogsById = [:]
            checkLogError = nil
            lastFixLoopResult = nil
            syncedDraftReviewId = nil
            actionError = nil
            currentStopId = nil
            foldOverrides = [:]
            markingViewed = []
        }
        .onChange(of: envelope?.activeReview.draft?.id) { _, _ in
            syncDraftFields(from: envelope?.activeReview.draft)
        }
        .onAppear {
            context.store.observe(listRequest)
            if let target = activeTarget {
                context.store.observe(detailRequest(for: target))
            }
            context.chrome = currentChrome
            context.onCommand = { command in
                handleCommand(command)
            }
            syncDraftFields(from: envelope?.activeReview.draft)
        }
        .onDisappear {
            context.onCommand = nil
            context.store.stopObserving(listRequest.key)
            if let target = activeTarget {
                context.store.stopObserving(detailRequest(for: target).key)
            }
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
                selectedFilePath: selectedFilePath,
                guide: envelope?.guide
            )
            return NativeChrome(
                title: "\(pr.repository)#\(pr.number)",
                subtitle: pr.title,
                toolbarItems: [
                    ShellToolbarItem(
                        id: "pr.inspector",
                        label: showInspector ? "Hide Inspector" : "Show Inspector",
                        icon: "sidebar-right",
                        kind: .toggle,
                        on: showInspector
                    ),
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
            case "pr.inspector":
                withAnimation(.easeInOut(duration: 0.16)) {
                    showInspector.toggle()
                }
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
            foldOverrides[path] = false
            selectedFilePath = path
            focusedLocation = JumpLocation(path: path, line: 0)
        }
    }

    // MARK: - Queue / Hub View (`/prs`)

    private func queueHubView(entry: QueryEntry<WorkbenchPRFeed>, p: NativePalette) -> some View {
        let feed = entry.data
        let items = feed?.items ?? []
        let filtered = PRWorkbenchLogic.filterAndSort(items, scope: scope, search: searchQuery)

        return VStack(spacing: 0) {
            // Queue header bar
            HStack(spacing: 10) {
                HStack(spacing: 4) {
                    ForEach(PRQueueScope.allCases) { sc in
                        let count = PRWorkbenchLogic.filterAndSort(items, scope: sc, search: "").count
                        let isSelected = scope == sc
                        Button {
                            scope = sc
                        } label: {
                            HStack(spacing: 5) {
                                Image(systemName: sc.icon)
                                    .font(.system(size: 11))
                                Text(sc.shortLabel)
                                    .font(.system(size: 12, weight: isSelected ? .semibold : .medium))
                                if count > 0 {
                                    Text("\(count)")
                                        .font(.system(size: 10, weight: .semibold, design: .monospaced))
                                        .padding(.horizontal, 5)
                                        .padding(.vertical, 1)
                                        .background(
                                            isSelected ? p.accent.opacity(0.22) : p.border.opacity(0.4),
                                            in: Capsule()
                                        )
                                }
                            }
                            .foregroundStyle(isSelected ? p.accent : p.secondaryText)
                            .padding(.horizontal, 10)
                            .padding(.vertical, 6)
                            .background(isSelected ? p.selected : Color.clear, in: RoundedRectangle(cornerRadius: 7))
                        }
                        .buttonStyle(.plain)
                    }
                }

                Spacer()

                HStack(spacing: 6) {
                    Image(systemName: "magnifyingglass")
                        .font(.system(size: 11))
                        .foregroundStyle(p.tertiaryText)
                    TextField("Filter by title, repo, branch, @author\u{2026}", text: $searchQuery)
                        .textFieldStyle(.plain)
                        .font(.system(size: 12))
                        .frame(width: 220)
                    if !searchQuery.isEmpty {
                        Button {
                            searchQuery = ""
                        } label: {
                            Image(systemName: "xmark.circle.fill")
                                .font(.system(size: 11))
                                .foregroundStyle(p.tertiaryText)
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 5)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border))

                Button {
                    Task { await refreshActiveData() }
                } label: {
                    Label("Refresh", systemImage: "arrow.clockwise")
                }
                .buttonStyle(.vesper(.outline))
                .controlSize(.small)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .background(p.surface)

            Divider().overlay(p.border)

            if let error = entry.error, feed == nil {
                QueryErrorView(message: error.localizedDescription) {
                    context.store.load(listRequest)
                }
            } else if entry.isFetching && feed == nil {
                VStack(spacing: 10) {
                    ForEach(0..<4, id: \.self) { _ in
                        SkeletonBar(height: 64)
                    }
                }
                .padding(20)
                Spacer()
            } else if feed?.configured == false {
                VStack(spacing: 12) {
                    Image(systemName: "key.fill")
                        .font(.system(size: 28))
                        .foregroundStyle(p.tertiaryText)
                    Text("Connect GitHub to review pull requests")
                        .font(.system(size: 15, weight: .semibold))
                        .foregroundStyle(p.text)
                    Text("Add a GitHub personal access token (`git:pat`) in Settings \u{2192} Connections & secrets to load your open pull requests, run 4-angle AI pre-reviews, and submit reviews.")
                        .font(.system(size: 12))
                        .foregroundStyle(p.secondaryText)
                        .multilineTextAlignment(.center)
                        .frame(maxWidth: 420)
                    Button("Open Settings") {
                        context.navigate("/settings")
                    }
                    .buttonStyle(.vesper(.primary))
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .padding(32)
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 10) {
                        if let pending = feed?.pendingReviews, !pending.isEmpty {
                            queuePendingReviewsBanner(pending, p: p)
                        }

                        if filtered.isEmpty {
                            VStack(spacing: 8) {
                                Image(systemName: "checkmark.circle")
                                    .font(.system(size: 26))
                                    .foregroundStyle(p.tertiaryText)
                                Text("No pull requests in \(scope.label)")
                                    .font(.system(size: 14, weight: .semibold))
                                    .foregroundStyle(p.text)
                                Text(searchQuery.isEmpty ? "You're all caught up." : "Try clearing your search filter.")
                                    .font(.system(size: 12))
                                    .foregroundStyle(p.secondaryText)
                            }
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 64)
                        } else {
                            ForEach(filtered) { item in
                                prQueueRow(item, p: p)
                            }
                        }
                    }
                    .padding(16)
                }
            }
        }
    }

    private func queuePendingReviewsBanner(_ pending: [PRReviewRecord], p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Image(systemName: "person.badge.shield.checkmark.fill")
                    .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
                Text("\(pending.count) persona-proposed \(pending.count == 1 ? "review" : "reviews") awaiting your approval")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(p.text)
                Spacer()
            }
            ForEach(pending) { rev in
                HStack(spacing: 8) {
                    TonePill(label: PRWorkbenchLogic.reviewEventLabel(rev.draftEvent), tone: "human")
                    Text("\(rev.repoOwner)/\(rev.repoName)#\(rev.prNumber)")
                        .font(.system(size: 11, weight: .semibold, design: .monospaced))
                        .foregroundStyle(p.text)
                    Text(rev.title.isEmpty ? rev.draftBody : rev.title)
                        .font(.system(size: 12))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                    Spacer()
                    Button("Inspect & Approve") {
                        context.navigate(PRWorkbenchLogic.prRoutePath(owner: rev.repoOwner, repo: rev.repoName, number: rev.prNumber))
                    }
                    .buttonStyle(.vesper(.approve))
                    .controlSize(.small)
                }
            }
        }
        .padding(12)
        .background(
            theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.12)),
            in: RoundedRectangle(cornerRadius: 10)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .stroke(theme.swiftUIColor("state-human", fallback: .orange).opacity(0.45))
        )
    }

    private func prQueueRow(_ item: WorkbenchPRItem, p: NativePalette) -> some View {
        Button {
            let path = PRWorkbenchLogic.prRoutePath(owner: item.owner, repo: item.repo, number: item.number)
            if context.currentEventModifiers.contains(.command) {
                context.openInNewTab(path)
            } else {
                context.navigate(path)
            }
        } label: {
            HStack(alignment: .top, spacing: 12) {
                ciStatusDot(item.ciState, p: p)
                    .padding(.top, 5)

                VStack(alignment: .leading, spacing: 5) {
                    HStack(spacing: 6) {
                        Text(item.title)
                            .font(.system(size: 13, weight: .semibold))
                            .foregroundStyle(p.text)
                            .lineLimit(2)

                        if item.draft {
                            TonePill(label: "Draft", tone: "neutral")
                        }
                        if item.localReviewStatus == "pending_approval" {
                            TonePill(label: "Persona Review", tone: "human")
                        } else if item.localReviewStatus == "draft" {
                            TonePill(label: "Local Draft", tone: "review")
                        }
                    }

                    HStack(spacing: 8) {
                        Text("\(item.repository)#\(item.number)")
                            .font(.system(size: 11, weight: .medium, design: .monospaced))
                            .foregroundStyle(p.secondaryText)

                        Text("@\(item.authorLogin)")
                            .font(.system(size: 11))
                            .foregroundStyle(p.secondaryText)

                        if !item.headRef.isEmpty {
                            HStack(spacing: 3) {
                                Image(systemName: "arrow.triangle.branch")
                                    .font(.system(size: 9))
                                Text("\(item.headRef) \u{2192} \(item.baseRef)")
                                    .lineLimit(1)
                            }
                            .font(.system(size: 10, design: .monospaced))
                            .foregroundStyle(p.tertiaryText)
                        }

                        if !item.updatedAt.isEmpty {
                            Text("\u{00B7} \(APIDate.waited(item.updatedAt))")
                                .font(.system(size: 11))
                                .foregroundStyle(p.tertiaryText)
                        }
                    }
                }

                Spacer(minLength: 8)

                VStack(alignment: .trailing, spacing: 5) {
                    HStack(spacing: 5) {
                        Text("+\(item.additions)")
                            .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                        Text("-\(item.deletions)")
                            .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                        Text("\(item.changedFiles)f")
                            .foregroundStyle(p.tertiaryText)
                    }
                    .font(.system(size: 11, weight: .medium, design: .monospaced))

                    HStack(spacing: 6) {
                        if item.unresolvedThreadCount > 0 {
                            TonePill(label: "\(item.unresolvedThreadCount) open", tone: "human")
                        }
                        if item.reviewRequested {
                            TonePill(label: "Requested", tone: "review")
                        }
                    }
                }
            }
            .padding(12)
            .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
            .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    // MARK: - Workbench Detail View (`/prs/:owner/:repo/:number`)

    @ViewBuilder
    private func workbenchDetailView(
        target: PRTarget,
        entry: QueryEntry<PRDetailEnvelope>?,
        p: NativePalette
    ) -> some View {
        if let error = entry?.error, entry?.data == nil {
            QueryErrorView(message: error.localizedDescription) {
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

                HStack(spacing: 0) {
                    diffWorkspace(target: target, pr: pr, active: active, guide: envelope.guide, p: p)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)

                    if showInspector {
                        Divider().overlay(p.border)
                        rightInspector(target: target, pr: pr, active: active, linked: envelope.linkedPushRequest, guide: envelope.guide, p: p)
                            .frame(width: 340)
                            .frame(maxHeight: .infinity)
                    }
                }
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

                // Run 4-Angle AI Pre-Review
                Button {
                    Task { await runPreReview(target: target) }
                } label: {
                    HStack(spacing: 5) {
                        if runningPreReview {
                            ProgressView().controlSize(.small)
                        } else {
                            Image(systemName: "sparkles")
                        }
                        Text(runningPreReview ? "Pre-Reviewing\u{2026}" : "4-Angle Pre-Review")
                    }
                }
                .buttonStyle(.vesper(.primary))
                .controlSize(.small)
                .disabled(runningPreReview)

                // Fix CI / Address Review
                Button {
                    showInspector = true
                    inspectorTab = .checks
                    Task { await launchFixLoop(target: target, mode: fixLoopMode, extra: fixLoopExtra) }
                } label: {
                    HStack(spacing: 5) {
                        if launchingFixLoop {
                            ProgressView().controlSize(.small)
                        } else {
                            Image(systemName: "wrench.and.screwdriver")
                        }
                        Text(launchingFixLoop ? "Launching\u{2026}" : "Fix CI / Review")
                    }
                }
                .buttonStyle(.vesper(.outline))
                .controlSize(.small)
                .disabled(launchingFixLoop)

                if !pr.url.isEmpty {
                    Button {
                        context.openExternal(pr.url)
                    } label: {
                        Label("GitHub", systemImage: "arrow.up.right.square")
                    }
                    .buttonStyle(.vesper(.outline))
                    .controlSize(.small)
                }

                Button {
                    withAnimation(.easeInOut(duration: 0.16)) {
                        showInspector.toggle()
                    }
                } label: {
                    Image(systemName: "sidebar.right")
                        .font(.system(size: 13))
                        .foregroundStyle(showInspector ? p.accent : p.secondaryText)
                        .frame(width: 28, height: 28)
                        .background(showInspector ? p.selected : Color.clear, in: RoundedRectangle(cornerRadius: 6))
                }
                .buttonStyle(.plain)
                .help(showInspector ? "Hide Inspector" : "Show Inspector")
            }

            // Metadata sub-row: branch badge, diffstats, commit selector, linked chat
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

                Spacer()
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

    // MARK: - Main Diff Workspace

    private func diffWorkspace(
        target: PRTarget,
        pr: PRDetail,
        active: PRActiveReviewState,
        guide: PRReviewGuide?,
        p: NativePalette
    ) -> some View {
        let diffActions = PRDiffActions(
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

        return ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 14) {
                    if !pr.body.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                        prDescriptionCard(bodyText: pr.body, p: p)
                    }

                    if pr.files.isEmpty {
                        VStack(spacing: 8) {
                            Image(systemName: "doc.text.magnifyingglass")
                                .font(.system(size: 24))
                                .foregroundStyle(p.tertiaryText)
                            Text("No changed files returned for this pull request.")
                                .font(.system(size: 13))
                                .foregroundStyle(p.secondaryText)
                        }
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 48)
                    } else {
                        ForEach(PRGuideLogic.readingOrder(pr.files, guide: guide)) { file in
                            let guideFile = PRGuideLogic.file(file.filename, in: guide)
                            let folded = foldOverrides[file.filename] ?? PRGuideLogic.startsFolded(guideFile)
                            VStack(alignment: .leading, spacing: 6) {
                                if let guideFile {
                                    guideFileBar(target: target, file: file, guideFile: guideFile, folded: folded, p: p)
                                }
                                if !folded {
                                    PRDiffView(
                                        file: file,
                                        comments: active.comments,
                                        threads: pr.threads,
                                        focusedLine: focusedLocation?.path == file.filename ? focusedLocation?.line : nil,
                                        actions: diffActions
                                    )
                                }
                            }
                            .id("file:\(file.filename)")
                        }
                    }
                }
                .padding(16)
            }
            .onChange(of: focusedLocation) { _, loc in
                guard let loc else { return }
                withAnimation(.easeInOut(duration: 0.2)) {
                    if loc.line > 0 {
                        proxy.scrollTo("line:\(loc.path):\(loc.line)", anchor: .center)
                    } else {
                        proxy.scrollTo("file:\(loc.path)", anchor: .top)
                    }
                }
            }
        }
    }

    /// The guide's strip above a file's diff: its viewed mark, why it matters
    /// or doesn't, and, when the diff is folded away, the file's name.
    private func guideFileBar(
        target: PRTarget,
        file: PRFile,
        guideFile: PRGuideFile,
        folded: Bool,
        p: NativePalette
    ) -> some View {
        let viewed = guideFile.view == PRGuideLogic.viewViewed
        return HStack(spacing: 8) {
            Button {
                Task { await setViewed(target: target, guideFile: guideFile, viewed: !viewed) }
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: viewed ? "checkmark.circle.fill" : "circle")
                        .foregroundStyle(viewed ? theme.swiftUIColor("pill-done-fg", fallback: .green) : p.tertiaryText)
                    Text(viewed ? "Viewed" : "Mark viewed")
                        .foregroundStyle(viewed ? p.secondaryText : p.text)
                }
                .font(.system(size: 11, weight: .medium))
            }
            .buttonStyle(.plain)
            .disabled(markingViewed.contains(file.filename))
            .accessibilityLabel(viewed ? "Viewed \(file.filename). Clear the mark" : "Mark \(file.filename) viewed")

            if guideFile.view == PRGuideLogic.viewChanged {
                TonePill(label: "Changed since you viewed it", tone: "human")
            }
            if guideFile.category == PRGuideLogic.categoryMechanical {
                TonePill(label: guideFile.mechanicalReason.isEmpty ? "Needs no reading" : guideFile.mechanicalReason, tone: "neutral")
            } else if guideFile.level != "low" {
                TonePill(label: PRGuideLogic.levelLabel(guideFile.level), tone: PRGuideLogic.levelTone(guideFile.level))
            }

            if folded {
                Text(file.filename)
                    .font(.system(size: 12, design: .monospaced))
                    .foregroundStyle(p.secondaryText)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text("+\(file.additions) \u{2212}\(file.deletions)")
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
            }

            Spacer(minLength: 8)

            Button(folded ? "Show diff" : "Hide diff") {
                withAnimation(.easeInOut(duration: 0.14)) {
                    foldOverrides[file.filename] = !folded
                }
            }
            .buttonStyle(.borderless)
            .font(.system(size: 11))
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
    }

    private func prDescriptionCard(bodyText: String, p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Button {
                withAnimation(.easeInOut(duration: 0.14)) {
                    showPRDescription.toggle()
                }
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: showPRDescription ? "chevron.down" : "chevron.right")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(p.secondaryText)
                    Text("Pull Request Description")
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(p.text)
                    Spacer()
                }
            }
            .buttonStyle(.plain)

            if showPRDescription {
                Text(bodyText)
                    .font(.system(size: 12))
                    .foregroundStyle(p.secondaryText)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.top, 4)
            }
        }
        .padding(12)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
    }

    // MARK: - Right 340pt Collapsible Inspector

    private func rightInspector(
        target: PRTarget,
        pr: PRDetail,
        active: PRActiveReviewState,
        linked: PRLinkedPushRequest?,
        guide: PRReviewGuide?,
        p: NativePalette
    ) -> some View {
        VStack(spacing: 0) {
            Picker("Inspector tab", selection: $inspectorTab) {
                ForEach(InspectorTab.allCases) { tab in
                    Text(tab.label).tag(tab)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .controlSize(.small)
            .padding(10)

            Divider().overlay(p.border)

            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    switch inspectorTab {
                    case .guide:
                        guideInspectorTab(target: target, guide: guide, p: p)
                    case .review:
                        reviewInspectorTab(target: target, pr: pr, active: active, p: p)
                    case .checks:
                        checksInspectorTab(target: target, pr: pr, linked: linked, p: p)
                    case .preReview:
                        preReviewInspectorTab(target: target, active: active, p: p)
                    }
                }
                .padding(12)
            }
        }
        .background(p.surface)
    }

    // MARK: Inspector Tab 0 — Guide

    @ViewBuilder
    private func guideInspectorTab(target: PRTarget, guide: PRReviewGuide?, p: NativePalette) -> some View {
        if let guide {
            let currentStop = guide.stops.first { $0.id == currentStopId }
            let currentFile = currentStop.flatMap { PRGuideLogic.file($0.path, in: guide) }
            let mechanical = guide.files.filter { $0.category == PRGuideLogic.categoryMechanical }

            VStack(alignment: .leading, spacing: 12) {
                VStack(alignment: .leading, spacing: 5) {
                    ProgressView(value: PRGuideLogic.progressFraction(guide))
                        .tint(theme.swiftUIColor("pill-done-fg", fallback: .green))
                    Text(PRGuideLogic.progressLine(guide.summary))
                        .font(.system(size: 11))
                        .foregroundStyle(p.secondaryText)
                }

                guideChecksLine(guide.summary, p: p)

                HStack(spacing: 6) {
                    Button {
                        stepStop(-1, guide: guide)
                    } label: {
                        Image(systemName: "chevron.up")
                    }
                    .buttonStyle(.vesper(.outline))
                    .controlSize(.small)
                    .keyboardShortcut(.upArrow, modifiers: [.command, .option])
                    .help("Previous stop (\u{2325}\u{2318}\u{2191})")
                    .accessibilityLabel("Previous stop")

                    Button(currentStop == nil ? "Start with the riskiest" : "Next stop") {
                        stepStop(1, guide: guide)
                    }
                    .buttonStyle(.vesper(.primary))
                    .controlSize(.small)
                    .keyboardShortcut(.downArrow, modifiers: [.command, .option])
                    .help("Next stop (\u{2325}\u{2318}\u{2193})")

                    Spacer(minLength: 4)

                    if let position = PRGuideLogic.position(of: currentStopId, in: guide) {
                        Text("Stop \(position) of \(guide.stops.count)")
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(p.tertiaryText)
                    }
                }
                .disabled(guide.stops.isEmpty)

                if let currentFile, currentFile.view != PRGuideLogic.viewViewed {
                    Button("Mark this file viewed and go on") {
                        Task { await setViewed(target: target, guideFile: currentFile, viewed: true) }
                    }
                    .buttonStyle(.vesper(.outline))
                    .controlSize(.small)
                    .keyboardShortcut("v", modifiers: [.command, .option])
                    .help("Mark the file viewed (\u{2325}\u{2318}V)")
                    .disabled(markingViewed.contains(currentFile.path))
                }

                Divider().overlay(p.border)

                if guide.stops.isEmpty {
                    Text("Nothing in this pull request needs a close read.")
                        .font(.system(size: 12))
                        .foregroundStyle(p.secondaryText)
                } else {
                    Text("Reading order, riskiest first")
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(p.text)
                    VStack(alignment: .leading, spacing: 6) {
                        ForEach(guide.stops) { stop in
                            guideStopRow(stop, file: PRGuideLogic.file(stop.path, in: guide), isCurrent: stop.id == currentStopId, p: p)
                        }
                    }
                }

                if !mechanical.isEmpty {
                    Divider().overlay(p.border)
                    DisclosureGroup("Needs no reading (\(mechanical.count))") {
                        VStack(alignment: .leading, spacing: 6) {
                            ForEach(mechanical) { file in
                                HStack(spacing: 6) {
                                    Text(ChatCodeReviewLogic.baseName(file.path))
                                        .font(.system(size: 11, design: .monospaced))
                                        .foregroundStyle(p.secondaryText)
                                        .lineLimit(1)
                                        .truncationMode(.middle)
                                    Spacer(minLength: 4)
                                    Text(file.mechanicalReason)
                                        .font(.system(size: 11))
                                        .foregroundStyle(p.tertiaryText)
                                }
                            }
                        }
                        .padding(.top, 6)
                    }
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(p.secondaryText)
                }
            }
        } else {
            Text("This server doesn't provide a review guide yet. Update Vesper's server to get the riskiest-first reading order.")
                .font(.system(size: 12))
                .foregroundStyle(p.secondaryText)
        }
    }

    @ViewBuilder
    private func guideChecksLine(_ summary: PRGuideSummary, p: NativePalette) -> some View {
        if !summary.failingChecks.isEmpty {
            Button {
                inspectorTab = .checks
            } label: {
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    Image(systemName: "xmark.octagon.fill")
                    Text("Failing: \(summary.failingChecks.joined(separator: ", "))")
                        .multilineTextAlignment(.leading)
                }
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
            .buttonStyle(.plain)
            .help("Open the checks")
        } else if summary.pendingChecks > 0 {
            Label("\(summary.pendingChecks) \(summary.pendingChecks == 1 ? "check" : "checks") still running", systemImage: "clock")
                .font(.system(size: 11))
                .foregroundStyle(p.secondaryText)
        } else if summary.passingChecks > 0 {
            Label("\(summary.passingChecks) \(summary.passingChecks == 1 ? "check" : "checks") passing", systemImage: "checkmark.circle")
                .font(.system(size: 11))
                .foregroundStyle(theme.swiftUIColor("pill-done-fg", fallback: .green))
        }
    }

    private func guideStopRow(_ stop: PRGuideStop, file: PRGuideFile?, isCurrent: Bool, p: NativePalette) -> some View {
        let viewed = file?.view == PRGuideLogic.viewViewed
        return Button {
            goToStop(stop)
        } label: {
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    TonePill(label: PRGuideLogic.levelLabel(stop.level), tone: PRGuideLogic.levelTone(stop.level))
                    Text("\(ChatCodeReviewLogic.baseName(stop.path)):\(stop.line)")
                        .font(.system(size: 11, weight: .semibold, design: .monospaced))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Spacer(minLength: 4)
                    if viewed {
                        Image(systemName: "checkmark.circle.fill")
                            .font(.system(size: 11))
                            .foregroundStyle(theme.swiftUIColor("pill-done-fg", fallback: .green))
                    } else if file?.view == PRGuideLogic.viewChanged {
                        TonePill(label: "Changed", tone: "human")
                    }
                }
                if !stop.reasons.isEmpty {
                    Text(stop.reasons.joined(separator: " \u{00B7} "))
                        .font(.system(size: 11))
                        .foregroundStyle(p.secondaryText)
                        .multilineTextAlignment(.leading)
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
            .padding(8)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(isCurrent ? theme.swiftUIColor("selected", fallback: p.surface) : p.background, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(isCurrent ? p.accent : p.border))
            .opacity(viewed && !isCurrent ? 0.6 : 1)
            .contentShape(RoundedRectangle(cornerRadius: 8))
        }
        .buttonStyle(.plain)
        .accessibilityLabel("\(PRGuideLogic.levelLabel(stop.level)): \(stop.path) line \(stop.line). \(stop.reasons.joined(separator: ", "))")
    }

    // MARK: Inspector Tab 1 — Review

    private func reviewInspectorTab(
        target: PRTarget,
        pr: PRDetail,
        active: PRActiveReviewState,
        p: NativePalette
    ) -> some View {
        let draftId = active.draft?.id
        let stagedComments = active.comments.filter { comment in
            (comment.status == "draft" || comment.status == "promoted")
                && (draftId == nil || comment.reviewId == draftId)
        }
        let suggestionCount = active.comments.filter { $0.status == "suggested" }.count

        return VStack(alignment: .leading, spacing: 12) {
            Text("Review Decision")
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(p.text)

            Picker("Decision", selection: $draftEvent) {
                Text("Comment").tag("COMMENT")
                Text("Approve").tag("APPROVE")
                Text("Request Changes").tag("REQUEST_CHANGES")
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .controlSize(.small)

            VStack(alignment: .leading, spacing: 4) {
                Text("Review Summary")
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(p.secondaryText)
                TextEditor(text: $draftBody)
                    .font(.system(size: 12))
                    .frame(minHeight: 96, maxHeight: 160)
                    .padding(6)
                    .background(p.background, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
            }

            HStack(spacing: 8) {
                Button(savingDraft ? "Saving\u{2026}" : "Save Draft") {
                    Task { await saveDraftReview(target: target, pr: pr) }
                }
                .buttonStyle(.vesper(.outline))
                .controlSize(.small)
                .disabled(savingDraft || submittingReview)

                Spacer()

                Button(submittingReview ? "Submitting\u{2026}" : "Submit Review to GitHub") {
                    Task {
                        await prepareAndConfirmSubmit(target: target, pr: pr, active: active, stagedCount: stagedComments.count)
                    }
                }
                .buttonStyle(.vesper(.primary))
                .controlSize(.small)
                .disabled(submittingReview)
            }

            if suggestionCount > 0 {
                Text("\(suggestionCount) AI pre-review \(suggestionCount == 1 ? "suggestion" : "suggestions") still unpromoted (will not be posted until promoted).")
                    .font(.system(size: 11))
                    .foregroundStyle(p.tertiaryText)
            }

            Divider().overlay(p.border)

            HStack {
                Text("Staged Inline Comments")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(p.text)
                Spacer()
                TonePill(label: "\(stagedComments.count)", tone: stagedComments.isEmpty ? "neutral" : "review")
            }

            if stagedComments.isEmpty {
                Text("Hover any diff line and click `+` to stage an inline comment, or promote an AI pre-review suggestion.")
                    .font(.system(size: 11))
                    .foregroundStyle(p.tertiaryText)
                    .padding(.vertical, 4)
            } else {
                ForEach(stagedComments) { comment in
                    Button {
                        jumpTo(path: comment.path, line: comment.line)
                    } label: {
                        VStack(alignment: .leading, spacing: 4) {
                            HStack(spacing: 6) {
                                Text("\(ChatCodeReviewLogic.baseName(comment.path)):\(comment.line)")
                                    .font(.system(size: 11, weight: .semibold, design: .monospaced))
                                    .foregroundStyle(p.accent)
                                TonePill(
                                    label: comment.status == "promoted" ? "Promoted" : "Draft",
                                    tone: comment.status == "promoted" ? "done" : "review"
                                )
                                Spacer()
                            }
                            Text(comment.body)
                                .font(.system(size: 11))
                                .foregroundStyle(p.secondaryText)
                                .lineLimit(2)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .padding(8)
                        .background(p.background, in: RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                    }
                    .buttonStyle(.plain)
                }
            }
        }
    }

    // MARK: Inspector Tab 2 — Checks & Logs + Fix Loop

    private func checksInspectorTab(
        target: PRTarget,
        pr: PRDetail,
        linked: PRLinkedPushRequest?,
        p: NativePalette
    ) -> some View {
        let failingCount = pr.checkRuns.filter { $0.status == "completed" && PRWorkbenchLogic.isCheckFailure($0.conclusion) }.count
        let unresolvedCount = pr.threads.filter { !$0.resolved }.count

        return VStack(alignment: .leading, spacing: 12) {
            // Closed-loop Fix CI / Address Review launcher card
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 6) {
                    Image(systemName: "wrench.and.screwdriver.fill")
                        .font(.system(size: 12))
                        .foregroundStyle(p.accent)
                    Text("Autonomous Fix-PR & CI Loop")
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(p.text)
                }

                Text("Spawns a coding turn on `\(pr.headRef)` with failing check logs (\(failingCount)) and unresolved review threads (\(unresolvedCount)).")
                    .font(.system(size: 11))
                    .foregroundStyle(p.secondaryText)

                Picker("Fix mode", selection: $fixLoopMode) {
                    ForEach(FixLoopMode.allCases) { mode in
                        Text(mode.label).tag(mode)
                    }
                }
                .pickerStyle(.menu)
                .controlSize(.small)

                TextField("Optional extra instructions\u{2026}", text: $fixLoopExtra, axis: .vertical)
                    .textFieldStyle(.roundedBorder)
                    .font(.system(size: 11))
                    .lineLimit(1...3)

                HStack(spacing: 8) {
                    Button {
                        Task { await launchFixLoop(target: target, mode: fixLoopMode, extra: fixLoopExtra) }
                    } label: {
                        HStack(spacing: 5) {
                            if launchingFixLoop {
                                ProgressView().controlSize(.small)
                            } else {
                                Image(systemName: "play.fill")
                            }
                            Text(launchingFixLoop ? "Launching\u{2026}" : "Launch Fix Loop")
                        }
                        .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.vesper(.primary))
                    .controlSize(.small)
                    .disabled(launchingFixLoop)
                }

                if let chatId = lastFixLoopResult?.chatId ?? linked?.chatId, !chatId.isEmpty {
                    Button {
                        context.navigate("/chats/\(chatId)")
                    } label: {
                        Label("Open Coding Chat", systemImage: "arrow.right.circle")
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.vesper(.outline))
                    .controlSize(.small)
                }
            }
            .padding(10)
            .background(p.background, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.accent.opacity(0.35)))

            Divider().overlay(p.border)

            HStack {
                Text("Check Runs")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(p.text)
                Spacer()
                Text("\(pr.checkRuns.count)")
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
            }

            if pr.checkRuns.isEmpty {
                Text("No GitHub Actions or check runs reported for `\(String(pr.headSha.prefix(7)))`.")
                    .font(.system(size: 11))
                    .foregroundStyle(p.tertiaryText)
            } else {
                ForEach(pr.checkRuns) { check in
                    let isSelected = selectedCheckId == check.id
                    Button {
                        selectedCheckId = check.id
                        Task { await loadCheckLog(target: target, checkId: check.id) }
                    } label: {
                        HStack(spacing: 8) {
                            checkIcon(check, p: p)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(check.name)
                                    .font(.system(size: 12, weight: .medium))
                                    .foregroundStyle(p.text)
                                    .lineLimit(1)
                                Text(check.conclusion.isEmpty ? check.status : check.conclusion)
                                    .font(.system(size: 10, design: .monospaced))
                                    .foregroundStyle(p.tertiaryText)
                            }
                            Spacer()
                            if loadingCheckLogId == check.id {
                                ProgressView().controlSize(.small)
                            } else {
                                Image(systemName: "doc.text")
                                    .font(.system(size: 11))
                                    .foregroundStyle(isSelected ? p.accent : p.tertiaryText)
                            }
                        }
                        .padding(8)
                        .background(isSelected ? p.selected : p.background, in: RoundedRectangle(cornerRadius: 7))
                        .overlay(RoundedRectangle(cornerRadius: 7).stroke(isSelected ? p.accent.opacity(0.5) : p.border))
                    }
                    .buttonStyle(.plain)
                }
            }

            if let selectedCheckId {
                checkLogViewer(checkId: selectedCheckId, p: p)
            }
        }
    }

    @ViewBuilder
    private func checkLogViewer(checkId: Int64, p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text("Check Log")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(p.text)
                Spacer()
                if let log = checkLogsById[checkId], !log.log.isEmpty {
                    Button {
                        context.copyToClipboard(log.log)
                        context.showToast(ToastItemModel(id: "pr.copyLog", title: "Copied check log", tone: .success))
                    } label: {
                        Image(systemName: "doc.on.doc")
                            .font(.system(size: 11))
                            .foregroundStyle(p.secondaryText)
                    }
                    .buttonStyle(.plain)
                    .help("Copy log")
                }
            }

            if loadingCheckLogId == checkId {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("Fetching sanitized check log\u{2026}")
                        .font(.system(size: 11))
                        .foregroundStyle(p.secondaryText)
                }
                .padding(10)
            } else if let checkLogError {
                Text(checkLogError)
                    .font(.system(size: 11))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    .padding(8)
            } else if let log = checkLogsById[checkId] {
                if log.truncated {
                    Text("Showing tail of log (truncated for readability).")
                        .font(.system(size: 10))
                        .foregroundStyle(p.tertiaryText)
                }
                ScrollView([.vertical, .horizontal]) {
                    Text(log.log.isEmpty ? "No log output captured for this check run." : log.log)
                        .font(.system(size: 10.5, design: .monospaced))
                        .foregroundStyle(p.text)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(8)
                }
                .frame(height: 220)
                .background(p.background, in: RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border))
            }
        }
    }

    // MARK: Inspector Tab 3 — 4-Angle AI Pre-Review

    private func preReviewInspectorTab(
        target: PRTarget,
        active: PRActiveReviewState,
        p: NativePalette
    ) -> some View {
        let suggestions = active.comments
            .filter { $0.status == "suggested" }
            .sorted { a, b in
                let ra = PRWorkbenchLogic.severityMeta(a.severity).rank
                let rb = PRWorkbenchLogic.severityMeta(b.severity).rank
                if ra != rb { return ra < rb }
                if a.path != b.path { return a.path < b.path }
                return a.line < b.line
            }

        return VStack(alignment: .leading, spacing: 12) {
            VStack(alignment: .leading, spacing: 8) {
                Text("4-Angle Parallel AI Pre-Review")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(p.text)

                LazyVGrid(columns: [GridItem(.flexible()), GridItem(.flexible())], spacing: 6) {
                    ForEach(PRWorkbenchLogic.defaultAngles, id: \.self) { angleId in
                        let meta = PRWorkbenchLogic.angleMeta(angleId)
                        let enabled = selectedAngles.contains(angleId)
                        Button {
                            if enabled {
                                if selectedAngles.count > 1 { selectedAngles.remove(angleId) }
                            } else {
                                selectedAngles.insert(angleId)
                            }
                        } label: {
                            HStack(spacing: 5) {
                                Image(systemName: meta.symbol)
                                    .font(.system(size: 10))
                                Text(meta.shortLabel)
                                    .font(.system(size: 11, weight: .medium))
                                    .lineLimit(1)
                                Spacer(minLength: 0)
                            }
                            .foregroundStyle(enabled ? p.text : p.tertiaryText)
                            .padding(.horizontal, 8)
                            .padding(.vertical, 6)
                            .background(enabled ? p.selected : p.background, in: RoundedRectangle(cornerRadius: 7))
                            .overlay(RoundedRectangle(cornerRadius: 7).stroke(enabled ? p.accent.opacity(0.5) : p.border))
                        }
                        .buttonStyle(.plain)
                    }
                }

                Button {
                    Task { await runPreReview(target: target) }
                } label: {
                    HStack(spacing: 6) {
                        if runningPreReview {
                            ProgressView().controlSize(.small)
                        } else {
                            Image(systemName: "sparkles")
                        }
                        Text(runningPreReview ? "Analyzing Diff\u{2026}" : "Run 4-Angle Pre-Review")
                    }
                    .frame(maxWidth: .infinity)
                }
                .buttonStyle(.vesper(.primary))
                .controlSize(.small)
                .disabled(runningPreReview)
            }
            .padding(10)
            .background(p.background, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))

            if let latest = active.latestPrereview {
                VStack(alignment: .leading, spacing: 6) {
                    HStack {
                        Text("Latest Run")
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(p.text)
                        Spacer()
                        TonePill(label: "\(latest.findingsCount) findings", tone: latest.findingsCount > 0 ? "review" : "done")
                    }
                    if !latest.summaryMd.isEmpty {
                        Text(latest.summaryMd)
                            .font(.system(size: 11))
                            .foregroundStyle(p.secondaryText)
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .padding(10)
                .background(p.background, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
            }

            Divider().overlay(p.border)

            HStack {
                Text("Pinned Suggestions")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(p.text)
                Spacer()
                TonePill(label: "\(suggestions.count)", tone: suggestions.isEmpty ? "neutral" : "review")
            }

            if suggestions.isEmpty {
                Text("No active AI pre-review suggestions. Run a 4-angle pre-review to pin line-level findings.")
                    .font(.system(size: 11))
                    .foregroundStyle(p.tertiaryText)
            } else {
                ForEach(suggestions) { item in
                    let angle = PRWorkbenchLogic.angleMeta(item.angle)
                    let sev = PRWorkbenchLogic.severityMeta(item.severity)
                    Button {
                        jumpTo(path: item.path, line: item.line)
                    } label: {
                        VStack(alignment: .leading, spacing: 5) {
                            HStack(spacing: 6) {
                                Image(systemName: angle.symbol)
                                    .font(.system(size: 10))
                                    .foregroundStyle(p.secondaryText)
                                TonePill(label: sev.label, tone: sev.tone)
                                Text("\(ChatCodeReviewLogic.baseName(item.path)):\(item.line)")
                                    .font(.system(size: 10.5, weight: .semibold, design: .monospaced))
                                    .foregroundStyle(p.accent)
                                    .lineLimit(1)
                                Spacer()
                            }
                            Text(item.body)
                                .font(.system(size: 11))
                                .foregroundStyle(p.secondaryText)
                                .lineLimit(3)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .padding(8)
                        .background(p.background, in: RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                    }
                    .buttonStyle(.plain)
                }
            }
        }
    }

    // MARK: - Actions & Mutations

    private func jumpTo(path: String, line: Int) {
        selectedFilePath = path
        focusedLocation = JumpLocation(path: path, line: line)
    }

    private func goToStop(_ stop: PRGuideStop) {
        currentStopId = stop.id
        foldOverrides[stop.path] = false
        jumpTo(path: stop.path, line: stop.line)
    }

    private func stepStop(_ step: Int, guide: PRReviewGuide) {
        guard let stop = PRGuideLogic.stop(from: currentStopId, step: step, in: guide) else { return }
        goToStop(stop)
    }

    /// Marks a file viewed (or clears the mark) at the diff on screen. The
    /// cached guide is updated first so the screen answers at once; fetching
    /// the pull request again would cost a round of GitHub calls per tick.
    private func setViewed(target: PRTarget, guideFile: PRGuideFile, viewed: Bool) async {
        let request = detailRequest(for: target)
        guard let client = context.store.client,
              let before = context.store.entry(request).data,
              let guide = before.guide,
              !markingViewed.contains(guideFile.path)
        else { return }
        actionError = nil
        markingViewed.insert(guideFile.path)
        defer { markingViewed.remove(guideFile.path) }

        var optimistic = before
        optimistic.guide = PRGuideLogic.settingViewed(viewed, path: guideFile.path, in: guide)
        context.store.setData(optimistic, for: request)
        // The guide's default now decides the fold: a viewed file folds away.
        foldOverrides[guideFile.path] = nil
        let wasCurrent = guide.stops.first { $0.id == currentStopId }?.path == guideFile.path

        do {
            _ = try await client.send(PRWorkbenchAPI.setFileViewed(
                owner: target.owner,
                repo: target.repo,
                number: target.number,
                path: guideFile.path,
                patchHash: guideFile.patchHash,
                viewed: viewed
            ))
            if viewed, wasCurrent, let next = optimistic.guide,
               let stop = PRGuideLogic.stop(from: currentStopId, step: 1, in: next), stop.path != guideFile.path {
                goToStop(stop)
            }
        } catch {
            // Only undo this file's mark: other marks may have landed meanwhile.
            if var current = context.store.entry(request).data, let currentGuide = current.guide {
                var restored = currentGuide
                if let index = restored.files.firstIndex(where: { $0.path == guideFile.path }) {
                    restored.files[index] = guideFile
                    restored.summary.viewed = restored.files.filter { $0.view == PRGuideLogic.viewViewed }.count
                    restored.summary.changedSinceViewed = restored.files.filter { $0.view == PRGuideLogic.viewChanged }.count
                }
                current.guide = restored
                context.store.setData(current, for: request)
            }
            actionError = "Couldn't save the viewed mark: \(error.localizedDescription)"
        }
    }

    private func syncDraftFields(from draft: PRReviewRecord?) {
        guard let draft else { return }
        if syncedDraftReviewId != draft.id {
            syncedDraftReviewId = draft.id
            draftEvent = draft.draftEvent.isEmpty ? "COMMENT" : draft.draftEvent
            draftBody = draft.draftBody
        }
    }

    private func refreshActiveData() async {
        actionError = nil
        if let target = activeTarget {
            context.store.invalidate(PRWorkbenchAPI.detailInvalidation(owner: target.owner, repo: target.repo, number: target.number))
        } else {
            if let client = context.store.client {
                _ = try? await client.send(PRWorkbenchAPI.listPRs(scope: scope.apiScope, refresh: true))
            }
            context.store.invalidate(PRWorkbenchAPI.listInvalidation)
        }
        forceRefreshToken += 1
    }

    private func runPreReview(target: PRTarget) async {
        runningPreReview = true
        actionError = nil
        defer { runningPreReview = false }
        let orderedAngles = PRWorkbenchLogic.defaultAngles.filter { selectedAngles.contains($0) }
        do {
            let res = try await context.store.mutate(
                PRWorkbenchAPI.runPreReview(
                    owner: target.owner,
                    repo: target.repo,
                    number: target.number,
                    angles: orderedAngles.isEmpty ? nil : orderedAngles
                ),
                invalidating: PRWorkbenchAPI.detailInvalidation(owner: target.owner, repo: target.repo, number: target.number)
            )
            showInspector = true
            inspectorTab = .preReview
            context.showToast(ToastItemModel(
                id: "pr.prereview",
                title: "Pre-review complete",
                description: "\(res.findings.count) \(res.findings.count == 1 ? "finding" : "findings") pinned across \(res.run.angles.count) angles.",
                tone: .success
            ))
        } catch {
            actionError = error.localizedDescription
        }
    }

    private func saveDraftReview(target: PRTarget, pr: PRDetail) async {
        savingDraft = true
        actionError = nil
        defer { savingDraft = false }
        do {
            let saved = try await context.store.mutate(
                PRWorkbenchAPI.updateDraftReview(
                    owner: target.owner,
                    repo: target.repo,
                    number: target.number,
                    event: draftEvent,
                    body: draftBody,
                    headSha: pr.headSha,
                    baseSha: pr.baseSha,
                    title: pr.title,
                    prUrl: pr.url
                ),
                invalidating: PRWorkbenchAPI.detailInvalidation(owner: target.owner, repo: target.repo, number: target.number)
            )
            syncedDraftReviewId = saved.id
            context.showToast(ToastItemModel(id: "pr.draftSaved", title: "Review draft saved", tone: .success))
        } catch {
            actionError = error.localizedDescription
        }
    }

    private func prepareAndConfirmSubmit(
        target: PRTarget,
        pr: PRDetail,
        active: PRActiveReviewState,
        stagedCount: Int
    ) async {
        actionError = nil
        do {
            // Ensure a draft review record exists and has the latest event/body persisted before confirmation.
            let draft = try await context.store.mutate(
                PRWorkbenchAPI.updateDraftReview(
                    owner: target.owner,
                    repo: target.repo,
                    number: target.number,
                    event: draftEvent,
                    body: draftBody,
                    headSha: pr.headSha,
                    baseSha: pr.baseSha,
                    title: pr.title,
                    prUrl: pr.url
                ),
                invalidating: PRWorkbenchAPI.detailInvalidation(owner: target.owner, repo: target.repo, number: target.number)
            )
            syncedDraftReviewId = draft.id
            pendingSubmitConfirm = SubmitConfirmation(
                reviewId: draft.id,
                event: draftEvent,
                body: draftBody,
                commitId: pr.headSha,
                commentCount: stagedCount,
                isPersonaProposal: false
            )
        } catch {
            actionError = error.localizedDescription
        }
    }

    private func executeReviewSubmit(_ confirm: SubmitConfirmation) async {
        guard let target = activeTarget else { return }
        submittingReview = true
        actionError = nil
        pendingSubmitConfirm = nil
        defer { submittingReview = false }
        do {
            let res = try await context.store.mutate(
                PRWorkbenchAPI.submitReview(
                    reviewId: confirm.reviewId,
                    event: confirm.event,
                    body: confirm.body,
                    commitId: confirm.commitId
                ),
                invalidating: PRWorkbenchAPI.detailInvalidation(owner: target.owner, repo: target.repo, number: target.number)
            )
            if !confirm.isPersonaProposal {
                draftBody = ""
                draftEvent = "COMMENT"
                syncedDraftReviewId = nil
            }
            context.showToast(ToastItemModel(
                id: "pr.submitted",
                title: "Review submitted to GitHub",
                description: "\(PRWorkbenchLogic.reviewEventLabel(confirm.event)) · \(res.submittedComments) inline \(res.submittedComments == 1 ? "comment" : "comments")",
                tone: .success
            ))
        } catch {
            actionError = error.localizedDescription
        }
    }

    private func rejectReview(target: PRTarget, reviewId: String) async {
        submittingReview = true
        actionError = nil
        defer { submittingReview = false }
        do {
            _ = try await context.store.mutate(
                PRWorkbenchAPI.rejectReview(reviewId: reviewId),
                invalidating: PRWorkbenchAPI.detailInvalidation(owner: target.owner, repo: target.repo, number: target.number)
            )
            context.showToast(ToastItemModel(id: "pr.rejected", title: "Proposed review rejected", tone: .neutral))
        } catch {
            actionError = error.localizedDescription
        }
    }

    private func addInlineComment(
        target: PRTarget,
        pr: PRDetail,
        draftId: String?,
        path: String,
        line: Int,
        side: String,
        body: String
    ) async -> Bool {
        actionError = nil
        do {
            _ = try await context.store.mutate(
                PRWorkbenchAPI.addComment(
                    owner: target.owner,
                    repo: target.repo,
                    number: target.number,
                    path: path,
                    line: line,
                    side: side,
                    body: body,
                    reviewId: draftId,
                    headSha: pr.headSha
                ),
                invalidating: PRWorkbenchAPI.detailInvalidation(owner: target.owner, repo: target.repo, number: target.number)
            )
            return true
        } catch {
            actionError = error.localizedDescription
            return false
        }
    }

    private func updateInlineComment(target: PRTarget, commentId: String, body: String) async -> Bool {
        actionError = nil
        do {
            _ = try await context.store.mutate(
                PRWorkbenchAPI.updateComment(commentId: commentId, body: body),
                invalidating: PRWorkbenchAPI.detailInvalidation(owner: target.owner, repo: target.repo, number: target.number)
            )
            return true
        } catch {
            actionError = error.localizedDescription
            return false
        }
    }

    private func deleteInlineComment(target: PRTarget, commentId: String) async -> Bool {
        actionError = nil
        do {
            _ = try await context.store.mutate(
                PRWorkbenchAPI.deleteComment(commentId: commentId),
                invalidating: PRWorkbenchAPI.detailInvalidation(owner: target.owner, repo: target.repo, number: target.number)
            )
            return true
        } catch {
            actionError = error.localizedDescription
            return false
        }
    }

    private func promoteSuggestion(target: PRTarget, commentId: String, body: String) async -> Bool {
        actionError = nil
        do {
            _ = try await context.store.mutate(
                PRWorkbenchAPI.promoteSuggestion(commentId: commentId, body: body),
                invalidating: PRWorkbenchAPI.detailInvalidation(owner: target.owner, repo: target.repo, number: target.number)
            )
            context.showToast(ToastItemModel(id: "pr.promoted", title: "Promoted to staged review comment", tone: .success))
            return true
        } catch {
            actionError = error.localizedDescription
            return false
        }
    }

    private func dismissSuggestion(target: PRTarget, commentId: String) async -> Bool {
        actionError = nil
        do {
            _ = try await context.store.mutate(
                PRWorkbenchAPI.dismissSuggestion(commentId: commentId),
                invalidating: PRWorkbenchAPI.detailInvalidation(owner: target.owner, repo: target.repo, number: target.number)
            )
            return true
        } catch {
            actionError = error.localizedDescription
            return false
        }
    }

    private func replyToThread(target: PRTarget, inReplyToId: Int64, body: String) async -> Bool {
        actionError = nil
        do {
            _ = try await context.store.mutate(
                PRWorkbenchAPI.replyToThread(
                    owner: target.owner,
                    repo: target.repo,
                    number: target.number,
                    inReplyToId: inReplyToId,
                    body: body
                ),
                invalidating: PRWorkbenchAPI.detailInvalidation(owner: target.owner, repo: target.repo, number: target.number)
            )
            context.showToast(ToastItemModel(id: "pr.replied", title: "Reply posted on GitHub", tone: .success))
            return true
        } catch {
            actionError = error.localizedDescription
            return false
        }
    }

    private func resolveThread(target: PRTarget, threadNodeId: String, resolved: Bool) async -> Bool {
        actionError = nil
        do {
            _ = try await context.store.mutate(
                PRWorkbenchAPI.resolveThread(
                    owner: target.owner,
                    repo: target.repo,
                    number: target.number,
                    threadNodeId: threadNodeId,
                    resolved: resolved
                ),
                invalidating: PRWorkbenchAPI.detailInvalidation(owner: target.owner, repo: target.repo, number: target.number)
            )
            return true
        } catch {
            actionError = error.localizedDescription
            return false
        }
    }

    private func loadCheckLog(target: PRTarget, checkId: Int64) async {
        if checkLogsById[checkId] != nil { return }
        guard let client = context.store.client else { return }
        loadingCheckLogId = checkId
        checkLogError = nil
        defer { loadingCheckLogId = nil }
        do {
            let log = try await client.send(
                PRWorkbenchAPI.getCheckLog(owner: target.owner, repo: target.repo, number: target.number, checkId: checkId)
            )
            checkLogsById[checkId] = log
        } catch {
            checkLogError = error.localizedDescription
        }
    }

    private func launchFixLoop(target: PRTarget, mode: FixLoopMode, extra: String) async {
        launchingFixLoop = true
        actionError = nil
        defer { launchingFixLoop = false }
        do {
            let res = try await context.store.mutate(
                PRWorkbenchAPI.launchFixLoop(
                    owner: target.owner,
                    repo: target.repo,
                    number: target.number,
                    mode: mode.rawValue,
                    extraInstructions: extra
                ),
                invalidating: PRWorkbenchAPI.detailInvalidation(owner: target.owner, repo: target.repo, number: target.number)
            )
            lastFixLoopResult = res
            fixLoopExtra = ""
            context.showToast(
                ToastItemModel(
                    id: "pr.fixLoop",
                    title: "Fix loop launched",
                    description: "Click Open Coding Chat to follow progress on \(res.branch).",
                    tone: .success,
                    actionLabel: "Open Chat"
                )
            ) { event in
                if event == .action {
                    context.navigate("/chats/\(res.chatId)")
                }
            }
        } catch {
            actionError = error.localizedDescription
        }
    }

    // MARK: - Small UI Helpers

    private func ciStatusDot(_ ciState: String, p: NativePalette) -> some View {
        let color: Color = switch ciState.lowercased() {
        case "passing", "success": theme.swiftUIColor("state-done", fallback: .green)
        case "failing", "failure", "error": theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        case "pending", "in_progress", "queued": theme.swiftUIColor("state-human", fallback: .orange)
        default: p.tertiaryText
        }
        return Circle()
            .fill(color)
            .frame(width: 8, height: 8)
    }

    private func checkIcon(_ check: PRCheckRun, p: NativePalette) -> some View {
        let conclusion = check.conclusion.lowercased()
        let status = check.status.lowercased()
        let (symbol, color): (String, Color) = {
            if status != "completed" {
                return ("clock.fill", theme.swiftUIColor("state-human", fallback: .orange))
            }
            if PRWorkbenchLogic.isCheckFailure(conclusion) {
                return ("xmark.circle.fill", theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
            if conclusion == "success" {
                return ("checkmark.circle.fill", theme.swiftUIColor("state-done", fallback: .green))
            }
            return ("minus.circle.fill", p.tertiaryText)
        }()
        return Image(systemName: symbol)
            .font(.system(size: 13))
            .foregroundStyle(color)
    }

    private func prStateLabel(_ pr: PRDetail) -> String {
        if pr.merged { return "Merged" }
        if pr.draft { return "Draft" }
        return pr.state.isEmpty ? "Open" : pr.state.capitalized
    }

    private func prStateTone(_ pr: PRDetail) -> String {
        if pr.merged { return "review" }
        if pr.draft { return "neutral" }
        if pr.state.lowercased() == "closed" { return "blocked" }
        return "done"
    }
}
