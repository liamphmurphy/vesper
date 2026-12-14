import SwiftUI
import VesperCore

/// Merging from the workbench: the Merge button, its confirmation and the merge itself.
extension PRWorkbenchScreen {
    struct MergeConfirmation: Identifiable {
        let id = UUID()
        let method: String
        /// The head the person saw: GitHub refuses the merge if the branch moved since.
        let headSha: String
        let number: Int
        let headRef: String
        let baseRef: String
    }

    @ViewBuilder
    func mergeButton(target: PRTarget, pr: PRDetail, p: NativePalette) -> some View {
        let readiness = PRMergeLogic.readiness(pr)
        if pr.merged {
            Label("Merged", systemImage: "arrow.triangle.merge")
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(theme.swiftUIColor("pill-done-fg", fallback: .purple))
        } else {
            Button {
                openPanel = .merge
            } label: {
                HStack(spacing: 5) {
                    if merging {
                        ProgressView().controlSize(.small)
                    } else {
                        Image(systemName: "arrow.triangle.merge")
                    }
                    Text(merging ? "Merging\u{2026}" : "Merge")
                }
                .foregroundStyle(theme.swiftUIColor("pill-\(readiness.tone)-fg", fallback: p.text))
            }
            .buttonStyle(.vesper(.outline))
            .controlSize(.small)
            .disabled(merging)
            .help(readiness.detail.isEmpty ? readiness.headline : "\(readiness.headline): \(readiness.detail)")
            .popover(isPresented: panelBinding(.merge), arrowEdge: .bottom) {
                panelPopover {
                    PRMergePanel(
                        pr: pr,
                        method: Binding(
                            get: { PRMergeLogic.chosenMethod(pr, picked: mergeMethod, lastUsed: lastMergeMethod) },
                            set: { mergeMethod = $0 }
                        ),
                        onShowChecks: { openPanel = .checks },
                        onMerge: { method in
                            openPanel = nil
                            pendingMerge = MergeConfirmation(method: method, headSha: pr.headSha, number: pr.number, headRef: pr.headRef, baseRef: pr.baseRef)
                        }
                    )
                }
            }
            .alert(
                "Merge pull request?",
                isPresented: Binding(
                    get: { pendingMerge != nil },
                    set: { if !$0 { pendingMerge = nil } }
                ),
                presenting: pendingMerge
            ) { confirm in
                Button("Cancel", role: .cancel) { pendingMerge = nil }
                Button(enPrMergeMethodLabel(method: confirm.method)) {
                    Task { await executeMerge(target: target, confirm) }
                }
            } message: { confirm in
                Text("\(enPrMergeMethodLabel(method: confirm.method)) #\(confirm.number): \(confirm.headRef) at \(String(confirm.headSha.prefix(7))) into \(confirm.baseRef) on GitHub. This can't be undone from Vesper.")
            }
        }
    }

    func executeMerge(target: PRTarget, _ confirm: MergeConfirmation) async {
        merging = true
        actionError = nil
        pendingMerge = nil
        defer { merging = false }
        do {
            let res = try await context.store.mutate(
                PRWorkbenchAPI.mergePR(owner: target.owner, repo: target.repo, number: target.number, method: confirm.method, expectedHeadSha: confirm.headSha),
                invalidating: PRWorkbenchAPI.detailInvalidation(owner: target.owner, repo: target.repo, number: target.number)
            )
            lastMergeMethod = confirm.method
            mergeMethod = nil
            context.showToast(ToastItemModel(
                id: "pr.merged",
                title: "Merged #\(confirm.number) into \(confirm.baseRef)",
                description: res.sha.isEmpty ? enPrMergeMethodLabel(method: confirm.method) : "\(enPrMergeMethodLabel(method: confirm.method)) \u{00B7} \(String(res.sha.prefix(7)))",
                tone: .success
            ))
            // The queue caches GitHub's list for a while; ask for a fresh one so the merged PR leaves it.
            if let client = context.store.client {
                _ = try? await client.send(PRWorkbenchAPI.listPRs(scope: scope.apiScope, refresh: true))
            }
            context.store.invalidate(PRWorkbenchAPI.listInvalidation)
        } catch {
            actionError = Self.userFacingErrorMessage(error)
        }
    }
}

/// The Merge popover: whether GitHub will take it and why, every check and status on the
/// head (what blocks first), the method, and the button that asks for confirmation.
struct PRMergePanel: View {
    @Environment(\.vesperTheme) private var theme
    let pr: PRDetail
    @Binding var method: String
    let onShowChecks: () -> Void
    let onMerge: (_ method: String) -> Void

    var body: some View {
        let p = theme.palette
        let readiness = PRMergeLogic.readiness(pr)
        let headline = PRMergeLogic.ciHeadline(pr.ci)

        VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                TonePill(label: readiness.headline, tone: readiness.tone)
                Text("\(pr.headRef) \u{2192} \(pr.baseRef)")
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            if !readiness.detail.isEmpty {
                Text(readiness.detail)
                    .font(.system(size: 12))
                    .foregroundStyle(p.secondaryText)
                    .fixedSize(horizontal: false, vertical: true)
            }

            Divider().overlay(p.border)

            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 6) {
                    Image(systemName: headline.symbol)
                        .foregroundStyle(theme.swiftUIColor("pill-\(headline.tone)-fg", fallback: p.secondaryText))
                    Text(pr.ci.total == 0 ? "No CI reported on \(String(pr.headSha.prefix(7)))" : "\(pr.ci.passing) of \(pr.ci.total) passed")
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(p.text)
                    Spacer()
                    if pr.ci.total > 0 {
                        Button("Details", action: onShowChecks)
                            .buttonStyle(.borderless)
                            .font(.system(size: 11))
                    }
                }
                ForEach(PRMergeLogic.blockingFirst(pr.checkRuns)) { check in
                    HStack(spacing: 6) {
                        PRCheckRunIcon(check: check)
                        Text(check.name)
                            .font(.system(size: 11.5))
                            .foregroundStyle(p.text)
                            .lineLimit(1)
                        Spacer()
                        Text(check.conclusion.isEmpty ? check.status : check.conclusion)
                            .font(.system(size: 10, design: .monospaced))
                            .foregroundStyle(p.tertiaryText)
                    }
                }
                PRCommitStatusRows(statuses: pr.statuses)
            }

            Divider().overlay(p.border)

            Picker("Method", selection: $method) {
                ForEach(PRMergeLogic.methods(pr), id: \.self) { m in
                    Text(enPrMergeMethodLabel(method: m)).tag(m)
                }
            }
            .pickerStyle(.menu)
            .controlSize(.small)

            Button {
                onMerge(method)
            } label: {
                Label(enPrMergeMethodLabel(method: method), systemImage: "arrow.triangle.merge")
                    .frame(maxWidth: .infinity)
            }
            .buttonStyle(.vesper(.primary))
            .controlSize(.small)
            .disabled(!readiness.canMerge || pr.headSha.isEmpty)
        }
    }
}

/// A check run's state as an icon: running, failed, passed, or neither.
struct PRCheckRunIcon: View {
    @Environment(\.vesperTheme) private var theme
    let check: PRCheckRun

    var body: some View {
        let conclusion = check.conclusion.lowercased()
        let (symbol, color): (String, Color) = {
            if check.status.lowercased() != "completed" {
                return ("clock.fill", theme.swiftUIColor("state-human", fallback: .orange))
            }
            if enPrWbIsCheckFailure(conclusion: conclusion) {
                return ("xmark.circle.fill", theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
            if conclusion == "success" {
                return ("checkmark.circle.fill", theme.swiftUIColor("state-done", fallback: .green))
            }
            return ("minus.circle.fill", theme.palette.tertiaryText)
        }()
        Image(systemName: symbol)
            .font(.system(size: 13))
            .foregroundStyle(color)
    }
}

/// Legacy commit statuses; each opens its CI page when it has one.
struct PRCommitStatusRows: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    let statuses: [PRCommitStatus]

    var body: some View {
        let p = theme.palette
        ForEach(statuses) { status in
            Button {
                context.openExternal(status.targetUrl)
            } label: {
                HStack(spacing: 6) {
                    icon(status)
                    VStack(alignment: .leading, spacing: 1) {
                        Text(status.context)
                            .font(.system(size: 11.5))
                            .foregroundStyle(p.text)
                            .lineLimit(1)
                        if !status.description.isEmpty {
                            Text(status.description)
                                .font(.system(size: 10.5))
                                .foregroundStyle(p.tertiaryText)
                                .lineLimit(1)
                        }
                    }
                    Spacer()
                    if !status.targetUrl.isEmpty {
                        Image(systemName: "arrow.up.right.square")
                            .font(.system(size: 10))
                            .foregroundStyle(p.tertiaryText)
                    }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(status.targetUrl.isEmpty)
            .help(status.targetUrl.isEmpty ? status.context : "Open \(status.context) on its CI")
        }
    }

    private func icon(_ status: PRCommitStatus) -> some View {
        let (symbol, color): (String, Color) = switch status.state.lowercased() {
        case "success": ("checkmark.circle.fill", theme.swiftUIColor("state-done", fallback: .green))
        case "failure", "error": ("xmark.circle.fill", theme.swiftUIColor("pill-blocked-fg", fallback: .red))
        default: ("clock.fill", theme.swiftUIColor("state-human", fallback: .orange))
        }
        return Image(systemName: symbol)
            .font(.system(size: 13))
            .foregroundStyle(color)
    }
}
