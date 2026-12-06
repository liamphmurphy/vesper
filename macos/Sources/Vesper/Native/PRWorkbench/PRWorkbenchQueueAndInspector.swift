import AppKit
import SwiftUI
import VesperCore

extension PRWorkbenchScreen {

    // MARK: - Queue / Hub View (`/prs`)

    func queueHubView(entry: QueryEntry<WorkbenchPRFeed>, p: NativePalette) -> some View {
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
                ScrollViewReader { proxy in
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
                                ForEach(Array(filtered.enumerated()), id: \.element.id) { index, item in
                                    prQueueRow(item, index: index, p: p)
                                        .id(item.id)
                                }
                            }
                        }
                        .padding(16)
                    }
                    .onChange(of: context.find.current) { _, idx in
                        guard let idx, idx < filtered.count else { return }
                        withAnimation(.easeOut(duration: 0.16)) {
                            proxy.scrollTo(filtered[idx].id, anchor: .center)
                        }
                    }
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

    static func prQueueFindText(_ item: WorkbenchPRItem) -> String {
        "\(item.repository)#\(item.number) \(item.title) \(item.authorLogin) \(item.headRef) \(item.baseRef)"
    }

    private func prQueueRow(_ item: WorkbenchPRItem, index: Int, p: NativePalette) -> some View {
        let isFindCurrent = context.find.current == index && !context.find.query.isEmpty
        let isFindMatch = context.find.matches(Self.prQueueFindText(item))
        return Button {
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
            .background(isFindMatch ? p.selected : p.surface, in: RoundedRectangle(cornerRadius: 10))
            .overlay(
                RoundedRectangle(cornerRadius: 10).stroke(
                    isFindCurrent ? p.accent : (isFindMatch ? p.accent.opacity(0.6) : p.border),
                    lineWidth: isFindCurrent ? 1.5 : 1
                )
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    // MARK: - Right 340pt Collapsible Inspector

    func rightInspector(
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
}
