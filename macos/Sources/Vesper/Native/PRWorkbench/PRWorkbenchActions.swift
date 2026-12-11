import AppKit
import SwiftUI
import VesperCore

extension PRWorkbenchScreen {

    // MARK: - Actions & Mutations

    func jumpTo(path: String, line: Int, side: String = "RIGHT") {
        if selectedFilePath != path { changeIndex = nil }
        selectedFilePath = path
        focusedLocation = JumpLocation(path: path, line: line, side: side)
    }

    /// Opens a file in the focus reader at its top.
    func selectFile(_ path: String) {
        selectedFilePath = path
        changeIndex = nil
        focusedLocation = JumpLocation(path: path, line: 0)
    }

    func goToStop(_ stop: PRGuideStop) {
        currentStopId = stop.id
        jumpTo(path: stop.path, line: stop.line)
    }

    func stepStop(_ step: Int, guide: PRReviewGuide) {
        guard let stop = PRGuideLogic.stop(from: currentStopId, step: step, in: guide) else { return }
        goToStop(stop)
    }

    /// Marks a file viewed (or clears the mark) at the diff on screen. The
    /// cached guide is updated first so the screen answers at once; fetching
    /// the pull request again would cost a round of GitHub calls per tick.
    /// Marking the open file viewed moves the reader on to the next file that
    /// still needs reading.
    func setViewed(target: PRTarget, guideFile: PRGuideFile, viewed: Bool) async {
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
        if viewed, readerPath(before.pr.files, guide: guide) == guideFile.path {
            let order = PRGuideLogic.readingOrder(before.pr.files, guide: optimistic.guide).map(\.filename)
            if let next = PRDiffReadingLogic.nextUnreadPath(order, after: guideFile.path, guide: optimistic.guide) {
                selectFile(next)
            }
        }

        do {
            _ = try await client.send(PRWorkbenchAPI.setFileViewed(
                owner: target.owner,
                repo: target.repo,
                number: target.number,
                path: guideFile.path,
                patchHash: guideFile.patchHash,
                viewed: viewed
            ))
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
            actionError = "Couldn't save the viewed mark: \(Self.userFacingErrorMessage(error))"
        }
    }

    func syncDraftFields(from draft: PRReviewRecord?) {
        guard let draft else { return }
        if syncedDraftReviewId != draft.id {
            syncedDraftReviewId = draft.id
            draftEvent = draft.draftEvent.isEmpty ? "COMMENT" : draft.draftEvent
            draftBody = draft.draftBody
        }
    }

    func refreshActiveData() async {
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

    func runPreReview(target: PRTarget) async {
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
            context.showToast(ToastItemModel(
                id: "pr.prereview",
                title: "Pre-review complete",
                description: "\(res.findings.count) \(res.findings.count == 1 ? "finding" : "findings") pinned across \(res.run.angles.count) angles.",
                tone: .success
            ))
        } catch {
            actionError = Self.userFacingErrorMessage(error)
        }
    }

    func saveDraftReview(target: PRTarget, pr: PRDetail) async {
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
            actionError = Self.userFacingErrorMessage(error)
        }
    }

    func prepareAndConfirmSubmit(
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
            actionError = Self.userFacingErrorMessage(error)
        }
    }

    func executeReviewSubmit(_ confirm: SubmitConfirmation) async {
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
            actionError = Self.userFacingErrorMessage(error)
        }
    }

    func rejectReview(target: PRTarget, reviewId: String) async {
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
            actionError = Self.userFacingErrorMessage(error)
        }
    }

    func addInlineComment(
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
            actionError = Self.userFacingErrorMessage(error)
            return false
        }
    }

    func updateInlineComment(target: PRTarget, commentId: String, body: String) async -> Bool {
        actionError = nil
        do {
            _ = try await context.store.mutate(
                PRWorkbenchAPI.updateComment(commentId: commentId, body: body),
                invalidating: PRWorkbenchAPI.detailInvalidation(owner: target.owner, repo: target.repo, number: target.number)
            )
            return true
        } catch {
            actionError = Self.userFacingErrorMessage(error)
            return false
        }
    }

    func deleteInlineComment(target: PRTarget, commentId: String) async -> Bool {
        actionError = nil
        do {
            _ = try await context.store.mutate(
                PRWorkbenchAPI.deleteComment(commentId: commentId),
                invalidating: PRWorkbenchAPI.detailInvalidation(owner: target.owner, repo: target.repo, number: target.number)
            )
            return true
        } catch {
            actionError = Self.userFacingErrorMessage(error)
            return false
        }
    }

    func promoteSuggestion(target: PRTarget, commentId: String, body: String) async -> Bool {
        actionError = nil
        do {
            _ = try await context.store.mutate(
                PRWorkbenchAPI.promoteSuggestion(commentId: commentId, body: body),
                invalidating: PRWorkbenchAPI.detailInvalidation(owner: target.owner, repo: target.repo, number: target.number)
            )
            context.showToast(ToastItemModel(id: "pr.promoted", title: "Promoted to staged review comment", tone: .success))
            return true
        } catch {
            actionError = Self.userFacingErrorMessage(error)
            return false
        }
    }

    func dismissSuggestion(target: PRTarget, commentId: String) async -> Bool {
        actionError = nil
        do {
            _ = try await context.store.mutate(
                PRWorkbenchAPI.dismissSuggestion(commentId: commentId),
                invalidating: PRWorkbenchAPI.detailInvalidation(owner: target.owner, repo: target.repo, number: target.number)
            )
            return true
        } catch {
            actionError = Self.userFacingErrorMessage(error)
            return false
        }
    }

    func replyToThread(target: PRTarget, inReplyToId: Int64, body: String) async -> Bool {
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
            actionError = Self.userFacingErrorMessage(error)
            return false
        }
    }

    func resolveThread(target: PRTarget, threadNodeId: String, resolved: Bool) async -> Bool {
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
            actionError = Self.userFacingErrorMessage(error)
            return false
        }
    }

    func loadCheckLog(target: PRTarget, checkId: Int64) async {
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
            checkLogError = Self.userFacingErrorMessage(error)
        }
    }

    func fileContentCacheKey(path: String, ref: String) -> String {
        "\(ref):\(path)"
    }

    func loadFileContent(target: PRTarget, path: String, ref: String) async -> Result<PRFileContent, Error> {
        guard !ref.isEmpty else {
            return .failure(APIError.http(status: 422, message: "Missing commit SHA for this file."))
        }
        let key = fileContentCacheKey(path: path, ref: ref)
        if let cached = fileContentsByKey[key] {
            return .success(cached)
        }
        guard let client = context.store.client else {
            return .failure(APIError.unreachable)
        }
        do {
            let content = try await client.send(
                PRWorkbenchAPI.getFileContent(
                    owner: target.owner,
                    repo: target.repo,
                    number: target.number,
                    path: path,
                    ref: ref
                )
            )
            fileContentsByKey[key] = content
            return .success(content)
        } catch {
            return .failure(error)
        }
    }

    func launchFixLoop(target: PRTarget, mode: FixLoopMode, extra: String) async {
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
            actionError = Self.userFacingErrorMessage(error)
        }
    }

    // MARK: - Small UI Helpers

    func ciStatusDot(_ ciState: String, p: NativePalette) -> some View {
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

    func prStateLabel(_ pr: PRDetail) -> String {
        if pr.merged { return "Merged" }
        if pr.draft { return "Draft" }
        return pr.state.isEmpty ? "Open" : pr.state.capitalized
    }

    func prStateTone(_ pr: PRDetail) -> String {
        if pr.merged { return "review" }
        if pr.draft { return "neutral" }
        if pr.state.lowercased() == "closed" { return "blocked" }
        return "done"
    }
}
