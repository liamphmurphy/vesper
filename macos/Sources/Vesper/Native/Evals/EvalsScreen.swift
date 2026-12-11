import SwiftUI
import VesperCore

/// /evals: Native macOS Agent Eval, Replay & Harness Benchmark Studio.
struct EvalsScreen: View {
    typealias StudioTab = EvalsNav.StudioTab

    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    @State private var suites: [EvalSuite] = []
    @State private var selectedSuiteId: String?
    @State private var activeTab: StudioTab = .cases
    @State private var searchQuery = ""

    @State private var loadingSuites = true
    @State private var suitesError: String?

    @State private var runs: [EvalRun] = []
    @State private var loadingRuns = false
    @State private var runsError: String?

    @State private var expandedRunIds: Set<String> = []
    @State private var runDetailsById: [String: EvalRunDetail] = [:]
    @State private var loadingRunDetailIds: Set<String> = []

    // Compare tab state
    @State private var baselineRunId = ""
    @State private var candidateRunId = ""
    @State private var comparison: EvalRunComparison?
    @State private var loadingComparison = false
    @State private var comparisonError: String?

    // Sheets & confirmations
    @State private var newSuiteSheetOpen = false
    @State private var addCaseSheetOpen = false
    @State private var runBenchmarkSheetOpen = false
    @State private var suitePendingDelete: EvalSuite?

    private var selectedSuite: EvalSuite? {
        guard let selectedSuiteId else { return nil }
        return suites.first { $0.id == selectedSuiteId }
    }

    private var currentChrome: NativeChrome {
        var items: [ShellToolbarItem] = [
            ShellToolbarItem(id: "evals.refresh", label: "Refresh", icon: "refresh", kind: .button, accent: false, showsLabel: false),
        ]
        if let suite = selectedSuite {
            items.append(
                ShellToolbarItem(id: "evals.add_case", label: "Add Case", icon: "checklist", kind: .button, accent: false, showsLabel: true)
            )
            items.append(
                ShellToolbarItem(id: "evals.run_benchmark", label: "Run Benchmark", icon: "play", kind: .button, disabled: suite.cases.isEmpty, accent: true, showsLabel: true)
            )
            items.append(
                ShellToolbarItem(id: "evals.new_suite", label: "New Suite", icon: "plus", kind: .button, accent: false, showsLabel: true)
            )
        } else {
            items.append(
                ShellToolbarItem(id: "evals.new_suite", label: "New Suite", icon: "plus", kind: .button, accent: true, showsLabel: true)
            )
        }
        return NativeChrome(
            title: "Eval Studio",
            subtitle: selectedSuite?.name ?? "Benchmarks & Replay",
            toolbarItems: items,
            navigator: EvalsNav.navModel(
                suites: suites,
                selectedSuiteId: selectedSuiteId,
                activeTab: activeTab,
                search: searchQuery,
                loading: loadingSuites
            )
        )
    }

    var body: some View {
        mainPane
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(theme.palette.background)
        .onChange(of: currentChrome, initial: true) { _, next in
            context.chrome = next
        }
        .onAppear {
            context.chrome = currentChrome
            context.onCommand = { command in handleCommand(command) }
        }
        .onDisappear {
            context.onCommand = nil
        }
        .task {
            await loadSuites(selectFirstIfNeeded: true)
        }
        .task(id: selectedSuiteId) {
            await loadRunsForSelectedSuite()
        }
        .task(id: "\(baselineRunId)|\(candidateRunId)|\(activeTab.rawValue)") {
            guard activeTab == .compare else { return }
            await loadComparisonIfReady()
        }
        .sheet(isPresented: $newSuiteSheetOpen) {
            NewEvalSuiteSheet { created in
                suites.insert(created, at: 0)
                selectedSuiteId = created.id
                activeTab = .cases
            }
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
        .sheet(isPresented: $addCaseSheetOpen) {
            if let suite = selectedSuite {
                AddEvalCaseSheet(suite: suite) { updated in
                    replaceSuite(updated)
                }
                .environment(context)
                .environment(\.vesperTheme, theme)
            }
        }
        .sheet(isPresented: $runBenchmarkSheetOpen) {
            if let suite = selectedSuite {
                ExecuteEvalRunSheet(suite: suite) { detail in
                    runs.insert(detail.run, at: 0)
                    runDetailsById[detail.run.id] = detail
                    expandedRunIds.insert(detail.run.id)
                    if baselineRunId.isEmpty {
                        baselineRunId = detail.run.id
                    } else if candidateRunId.isEmpty && detail.run.id != baselineRunId {
                        candidateRunId = detail.run.id
                    }
                    activeTab = .runs
                }
                .environment(context)
                .environment(\.vesperTheme, theme)
            }
        }
        .alert(
            "Delete Eval Suite?",
            isPresented: Binding(
                get: { suitePendingDelete != nil },
                set: { if !$0 { suitePendingDelete = nil } }
            ),
            presenting: suitePendingDelete
        ) { target in
            Button("Delete", role: .destructive) {
                deleteSuite(target)
            }
            Button("Cancel", role: .cancel) {
                suitePendingDelete = nil
            }
        } message: { target in
            Text("Delete \"\(target.name)\" and all of its recorded benchmark runs? This cannot be undone.")
        }
    }

    // MARK: - Native Shell Commands

    private func handleCommand(_ command: NativeCommand) {
        if case .toolbarAction(let itemId, _) = command {
            switch itemId {
            case "evals.new_suite":
                newSuiteSheetOpen = true
            case "evals.add_case":
                if selectedSuite != nil { addCaseSheetOpen = true }
            case "evals.run_benchmark":
                if let suite = selectedSuite, !suite.cases.isEmpty { runBenchmarkSheetOpen = true }
            case "evals.refresh":
                Task {
                    await loadSuites(selectFirstIfNeeded: false)
                    await loadRunsForSelectedSuite()
                }
            default:
                break
            }
            return
        }
        guard let action = EvalsNav.action(for: command) else { return }
        switch action {
        case .newSuite:
            newSuiteSheetOpen = true
        case .refresh:
            Task {
                await loadSuites(selectFirstIfNeeded: false)
                await loadRunsForSelectedSuite()
            }
        case .search(let query):
            searchQuery = query
        case .selectTab(let tab):
            activeTab = tab
        case .selectSuite(let id):
            selectedSuiteId = id
        case .runSuite(let id):
            selectedSuiteId = id
            runBenchmarkSheetOpen = true
        case .deleteSuite(let id):
            suitePendingDelete = suites.first { $0.id == id }
        }
    }

    private func tabIcon(_ tab: StudioTab) -> String {
        switch tab {
        case .cases: return "checklist"
        case .runs: return "play.circle"
        case .compare: return "arrow.left.arrow.right"
        }
    }

    // MARK: - Main Area

    @ViewBuilder
    private var mainPane: some View {
        if let suite = selectedSuite {
            VStack(alignment: .leading, spacing: 0) {
                suiteHeader(suite)
                Divider().overlay(theme.palette.border)

                ScrollView {
                    VStack(alignment: .leading, spacing: 18) {
                        switch activeTab {
                        case .cases:
                            casesTab(suite)
                        case .runs:
                            runsTab(suite)
                        case .compare:
                            compareTab
                        }
                    }
                    .padding(24)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        } else if loadingSuites {
            VStack(spacing: 12) {
                SkeletonBar(height: 60)
                SkeletonBar(height: 180)
            }
            .padding(28)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        } else if let suitesError, suites.isEmpty {
            QueryErrorView(message: suitesError) {
                Task { await loadSuites(selectFirstIfNeeded: true) }
            }
            .padding(28)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        } else {
            VStack(spacing: 12) {
                Image(systemName: "slider.horizontal.below.rectangle")
                    .font(.system(size: 36))
                    .foregroundStyle(theme.palette.tertiaryText)
                Text("Agent Eval & Harness Benchmark Studio")
                    .vesperText(.heading, theme)
                Text("Build deterministic and rubric-based eval suites, run benchmarks across Claude, Codex, Antigravity, or local models, and diff regressions side by side.")
                    .vesperText(.body, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                    .multilineTextAlignment(.center)
                    .frame(maxWidth: 480)
                Button {
                    newSuiteSheetOpen = true
                } label: {
                    Label("New Eval Suite", systemImage: "plus")
                }
                .buttonStyle(.vesper(.primary))
                .padding(.top, 4)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .padding(32)
        }
    }

    private func suiteHeader(_ suite: EvalSuite) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .top, spacing: 12) {
                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 8) {
                        Text(suite.name)
                            .vesperText(.heading, theme)
                        evalBadge(
                            label: "\(suite.cases.count) case\(suite.cases.count == 1 ? "" : "s")",
                            tone: "accent"
                        )
                    }
                    if !suite.description.isEmpty {
                        Text(suite.description)
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                    }
                }

                Spacer()

                Button {
                    Task {
                        await loadSuites(selectFirstIfNeeded: false)
                        await loadRunsForSelectedSuite()
                    }
                } label: {
                    Image(systemName: "arrow.clockwise")
                }
                .buttonStyle(.vesper())
                .help("Refresh suite and runs")

                Button {
                    runBenchmarkSheetOpen = true
                } label: {
                    Label("Run Benchmark", systemImage: "play.fill")
                }
                .buttonStyle(.vesper(.primary))
                .disabled(suite.cases.isEmpty)
                .help(suite.cases.isEmpty ? "Add at least one case before running a benchmark" : "Execute suite against a harness")
            }

            // Tab Strip
            HStack(spacing: 4) {
                ForEach(StudioTab.allCases, id: \.self) { tab in
                    let selected = activeTab == tab
                    let countSuffix: String = {
                        switch tab {
                        case .cases: return " (\(suite.cases.count))"
                        case .runs: return " (\(runs.count))"
                        case .compare: return ""
                        }
                    }()
                    Button {
                        activeTab = tab
                    } label: {
                        HStack(spacing: 5) {
                            Image(systemName: tabIcon(tab))
                                .font(.system(size: 11))
                            Text("\(tab.label)\(countSuffix)")
                                .font(.system(size: theme.pointSize(.small), weight: selected ? .semibold : .regular))
                        }
                        .foregroundStyle(selected ? theme.palette.accent : theme.palette.secondaryText)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 6)
                        .background(
                            selected ? theme.swiftUIColor("accent-soft", fallback: theme.palette.selected) : Color.clear,
                            in: Capsule()
                        )
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(3)
            .background(theme.palette.surface, in: Capsule())
            .overlay(Capsule().stroke(theme.palette.border))
        }
        .padding(.horizontal, 24)
        .padding(.vertical, 16)
    }

    // MARK: - Cases Tab

    private func casesTab(_ suite: EvalSuite) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("Evaluation Cases")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                Spacer()
                Button {
                    addCaseSheetOpen = true
                } label: {
                    Label("Add Case", systemImage: "plus")
                }
                .buttonStyle(.vesper())
            }

            if suite.cases.isEmpty {
                VStack(spacing: 10) {
                    Image(systemName: "doc.text.magnifyingglass")
                        .font(.system(size: 28))
                        .foregroundStyle(theme.palette.tertiaryText)
                    Text("No cases in this suite")
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    Text("Add test prompts with expected outputs and deterministic or rubric assertions.")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    Button {
                        addCaseSheetOpen = true
                    } label: {
                        Label("Add First Case", systemImage: "plus")
                    }
                    .buttonStyle(.vesper(.primary))
                    .padding(.top, 4)
                }
                .padding(.vertical, 44)
                .frame(maxWidth: .infinity)
                .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 12))
                .overlay(RoundedRectangle(cornerRadius: 12).stroke(theme.palette.border))
            } else {
                LazyVStack(alignment: .leading, spacing: 12) {
                    ForEach(suite.cases) { evalCase in
                        caseCard(suite: suite, evalCase: evalCase)
                    }
                }
            }
        }
    }

    private func caseCard(suite: EvalSuite, evalCase: EvalCase) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Text(evalCase.name.isEmpty ? evalCase.id : evalCase.name)
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(theme.palette.text)

                if let chatId = evalCase.sourceChatId, !chatId.isEmpty {
                    evalBadge(label: "Chat #\(evalCase.sourceMessageSeq)", tone: "accent")
                }

                Spacer()

                Text(evalCase.id)
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(theme.palette.tertiaryText)

                Button {
                    removeCase(evalCase, from: suite)
                } label: {
                    Image(systemName: "trash")
                        .font(.system(size: 11))
                }
                .buttonStyle(.vesper())
                .help("Remove case")
            }

            if !evalCase.systemPrompt.isEmpty {
                VStack(alignment: .leading, spacing: 3) {
                    Text("SYSTEM PROMPT")
                        .font(.system(size: 10, weight: .semibold, design: .monospaced))
                        .foregroundStyle(theme.palette.tertiaryText)
                    Text(evalCase.systemPrompt)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                        .lineLimit(3)
                }
            }

            VStack(alignment: .leading, spacing: 3) {
                Text("PROMPT")
                    .font(.system(size: 10, weight: .semibold, design: .monospaced))
                    .foregroundStyle(theme.palette.tertiaryText)
                Text(evalCase.prompt)
                    .vesperText(.body, theme)
                    .foregroundStyle(theme.palette.text)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(10)
                    .background(theme.swiftUIColor("surface-sunken", fallback: theme.palette.background), in: RoundedRectangle(cornerRadius: 8))
            }

            if !evalCase.expectedOutput.isEmpty {
                VStack(alignment: .leading, spacing: 3) {
                    Text("EXPECTED OUTPUT")
                        .font(.system(size: 10, weight: .semibold, design: .monospaced))
                        .foregroundStyle(theme.palette.tertiaryText)
                    Text(evalCase.expectedOutput)
                        .font(.system(size: theme.pointSize(.small), design: .monospaced))
                        .foregroundStyle(theme.palette.secondaryText)
                        .lineLimit(4)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(10)
                        .background(theme.swiftUIColor("surface-sunken", fallback: theme.palette.background), in: RoundedRectangle(cornerRadius: 8))
                }
            }

            if !evalCase.assertions.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(Array(evalCase.assertions.enumerated()), id: \.offset) { _, assertion in
                            assertionChip(assertion)
                        }
                    }
                }
            } else {
                Text("No assertions configured (auto-passes if execution succeeds)")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.tertiaryText)
            }
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
    }

    private func assertionChip(_ assertion: EvalAssertion) -> some View {
        let label = EvalsLogic.assertionKindLabel(assertion.kind)
        let detail: String = {
            if !assertion.path.isEmpty && !assertion.value.isEmpty {
                return "\(assertion.path) = \(assertion.value)"
            }
            if !assertion.value.isEmpty {
                return assertion.value
            }
            if assertion.min > 0 && assertion.max > 0 {
                return "\(Int(assertion.min))–\(Int(assertion.max))"
            }
            if assertion.max > 0 {
                return "≤ \(Int(assertion.max))"
            }
            if assertion.min > 0 {
                return "≥ \(Int(assertion.min))"
            }
            return ""
        }()

        return HStack(spacing: 5) {
            Text(label)
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(theme.palette.accent)
            if !detail.isEmpty {
                Text(detail)
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(theme.palette.secondaryText)
                    .lineLimit(1)
            }
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 4)
        .background(theme.swiftUIColor("accent-soft", fallback: theme.palette.selected), in: Capsule())
        .overlay(Capsule().stroke(theme.palette.accent.opacity(0.25)))
    }

    // MARK: - Runs Tab

    private func runsTab(_ suite: EvalSuite) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("Benchmark Runs")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                if !baselineRunId.isEmpty, let base = runs.first(where: { $0.id == baselineRunId }) {
                    evalBadge(label: "Baseline: \(runDisplayTitle(base))", tone: "accent")
                }
                Spacer()
                Button {
                    runBenchmarkSheetOpen = true
                } label: {
                    Label("Run Benchmark", systemImage: "play.fill")
                }
                .buttonStyle(.vesper(.primary))
                .disabled(suite.cases.isEmpty)
            }

            if loadingRuns && runs.isEmpty {
                VStack(spacing: 10) {
                    SkeletonBar(height: 84)
                    SkeletonBar(height: 84)
                }
            } else if let runsError {
                QueryErrorView(message: runsError) {
                    Task { await loadRunsForSelectedSuite() }
                }
            } else if runs.isEmpty {
                VStack(spacing: 10) {
                    Image(systemName: "gauge.with.dots.needle.33percent")
                        .font(.system(size: 28))
                        .foregroundStyle(theme.palette.tertiaryText)
                    Text("No benchmark runs yet")
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    Text("Execute this suite against a harness or local model to record pass rate, latency, tokens, and cost.")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                }
                .padding(.vertical, 44)
                .frame(maxWidth: .infinity)
                .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 12))
                .overlay(RoundedRectangle(cornerRadius: 12).stroke(theme.palette.border))
            } else {
                LazyVStack(alignment: .leading, spacing: 12) {
                    ForEach(runs) { run in
                        runRow(run)
                    }
                }
            }
        }
    }

    private func runRow(_ run: EvalRun) -> some View {
        let isExpanded = expandedRunIds.contains(run.id)
        let isBaseline = baselineRunId == run.id
        let passTone: String = {
            if run.summary.totalCases == 0 { return "muted" }
            if run.summary.passRate >= 0.999 { return "done" }
            if run.summary.passRate >= 0.6 { return "human" }
            return "blocked"
        }()
        let isLocalFree = (run.harness.lowercased() == "local" || run.harness.lowercased() == "dry-run")
            && run.summary.totalEstCostUsd == 0

        return VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .center, spacing: 10) {
                Button {
                    toggleExpandRun(run.id)
                } label: {
                    Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(theme.palette.secondaryText)
                        .frame(width: 18, height: 18)
                }
                .buttonStyle(.plain)

                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 8) {
                        Text(runDisplayTitle(run))
                            .font(.system(size: theme.pointSize(.body), weight: .semibold))
                            .foregroundStyle(theme.palette.text)

                        evalBadge(
                            label: "\(EvalsLogic.formatPercent(run.summary.passRate)) (\(run.summary.passedCases)/\(run.summary.totalCases))",
                            tone: passTone
                        )

                        evalBadge(label: run.harness, tone: "accent")

                        if !run.model.isEmpty {
                            Text(run.model)
                                .font(.system(size: 11, design: .monospaced))
                                .foregroundStyle(theme.palette.secondaryText)
                        }
                        if !run.effort.isEmpty {
                            evalBadge(label: "effort: \(run.effort)", tone: "muted")
                        }
                        if let codeMode = run.codeMode {
                            evalBadge(label: codeMode ? "Code Mode: on" : "Code Mode: off", tone: codeMode ? "done" : "muted")
                        }
                        if isBaseline {
                            TonePill(label: "Baseline", tone: "review")
                        }
                    }

                    HStack(spacing: 14) {
                        metricInline("Score", EvalsLogic.formatPercent(run.summary.avgScore))
                        metricInline("Latency", EvalsLogic.formatLatency(ms: Int64(run.summary.avgLatencyMs.rounded())))
                        metricInline("Tokens", "\(run.summary.totalTokens)")
                        metricInline("Cache Hit", EvalsLogic.formatPercent(run.summary.cacheHitRate))
                        metricInline(
                            "Cost",
                            isLocalFree ? "$0.00 (local)" : EvalsLogic.formatCostUSD(run.summary.totalEstCostUsd),
                            highlightDone: isLocalFree
                        )
                        if !run.createdAt.isEmpty {
                            Text(APIDate.timeline(run.createdAt))
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.tertiaryText)
                        }
                    }
                }

                Spacer()

                HStack(spacing: 6) {
                    Button(isBaseline ? "Baseline ✓" : "Set as Baseline") {
                        baselineRunId = run.id
                        if candidateRunId == run.id {
                            candidateRunId = ""
                        }
                        context.showToast(
                            ToastItemModel(
                                id: "evals.baseline.\(run.id)",
                                title: "Baseline set to \(runDisplayTitle(run))",
                                tone: .neutral
                            )
                        )
                    }
                    .buttonStyle(.vesper())

                    Button("Compare with\u{2026}") {
                        if baselineRunId.isEmpty {
                            baselineRunId = run.id
                            if let other = runs.first(where: { $0.id != run.id }) {
                                candidateRunId = other.id
                            }
                        } else if baselineRunId == run.id {
                            if let other = runs.first(where: { $0.id != run.id }) {
                                candidateRunId = other.id
                            }
                        } else {
                            candidateRunId = run.id
                        }
                        activeTab = .compare
                    }
                    .buttonStyle(.vesper())
                    .disabled(runs.count < 2)

                    Button {
                        deleteRun(run)
                    } label: {
                        Image(systemName: "trash")
                    }
                    .buttonStyle(.vesper())
                    .help("Delete run")
                }
            }

            if !run.errorText.isEmpty {
                Text("Run error: \(run.errorText)")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            if isExpanded {
                Divider().overlay(theme.palette.border)
                if loadingRunDetailIds.contains(run.id) && runDetailsById[run.id] == nil {
                    SkeletonBar(height: 64)
                } else if let detail = runDetailsById[run.id] {
                    if detail.caseResults.isEmpty {
                        Text("No case results recorded for this run.")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.tertiaryText)
                    } else {
                        VStack(alignment: .leading, spacing: 10) {
                            ForEach(detail.caseResults) { result in
                                caseResultCard(result)
                            }
                        }
                    }
                }
            }
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .stroke(isBaseline ? theme.palette.accent.opacity(0.45) : theme.palette.border)
        )
    }

    private func metricInline(_ label: String, _ value: String, highlightDone: Bool = false) -> some View {
        HStack(spacing: 4) {
            Text(label)
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.tertiaryText)
            Text(value)
                .font(.system(size: theme.pointSize(.small), weight: .medium, design: .monospaced))
                .foregroundStyle(
                    highlightDone
                        ? theme.swiftUIColor("pill-done-fg", fallback: .green)
                        : theme.palette.secondaryText
                )
        }
    }

    private func caseResultCard(_ result: EvalCaseResult) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                TonePill(label: result.passed ? "PASS" : "FAIL", tone: result.passed ? "done" : "blocked")
                Text(result.caseName.isEmpty ? result.caseId : result.caseName)
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                Spacer()
                Text("Score \(EvalsLogic.formatPercent(result.score))")
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(theme.palette.secondaryText)
                Text(EvalsLogic.formatLatency(ms: result.latencyMs))
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(theme.palette.tertiaryText)
                Text("\(result.inputTokens + result.outputTokens) tok")
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(theme.palette.tertiaryText)
                Text(EvalsLogic.formatCostUSD(result.estCostUsd))
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(theme.palette.tertiaryText)
            }

            if !result.errorText.isEmpty {
                Text(result.errorText)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            if !result.outputText.isEmpty {
                Text(result.outputText)
                    .font(.system(size: theme.pointSize(.small), design: .monospaced))
                    .foregroundStyle(theme.palette.text)
                    .textSelection(.enabled)
                    .lineLimit(8)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(10)
                    .background(theme.swiftUIColor("surface-sunken", fallback: theme.palette.background), in: RoundedRectangle(cornerRadius: 6))
            }

            if !result.assertionResults.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(Array(result.assertionResults.enumerated()), id: \.offset) { _, ar in
                        HStack(spacing: 8) {
                            Image(systemName: ar.skipped ? "minus.circle" : (ar.passed ? "checkmark.circle.fill" : "xmark.circle.fill"))
                                .font(.system(size: 12))
                                .foregroundStyle(
                                    ar.skipped
                                        ? theme.palette.tertiaryText
                                        : (ar.passed
                                            ? theme.swiftUIColor("pill-done-fg", fallback: .green)
                                            : theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                                )
                            Text(EvalsLogic.assertionKindLabel(ar.kind))
                                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                            if !ar.detail.isEmpty {
                                Text(ar.detail)
                                    .vesperText(.small, theme)
                                    .foregroundStyle(theme.palette.secondaryText)
                                    .lineLimit(2)
                            }
                            Spacer()
                            Text(ar.skipped ? "skipped" : EvalsLogic.formatPercent(ar.score))
                                .font(.system(size: 11, design: .monospaced))
                                .foregroundStyle(theme.palette.tertiaryText)
                        }
                    }
                }
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
    }

    // MARK: - Compare Tab (Side-by-Side Diff & Regression View)

    private var compareTab: some View {
        VStack(alignment: .leading, spacing: 16) {
            if runs.count < 2 {
                VStack(spacing: 10) {
                    Image(systemName: "arrow.left.arrow.right.circle")
                        .font(.system(size: 28))
                        .foregroundStyle(theme.palette.tertiaryText)
                    Text("Run at least two benchmarks to compare")
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    Text("Compare a baseline run against a candidate model, prompt, or harness to spot regressions, latency shifts, and cost deltas.")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                        .multilineTextAlignment(.center)
                        .frame(maxWidth: 460)
                }
                .padding(.vertical, 44)
                .frame(maxWidth: .infinity)
                .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 12))
                .overlay(RoundedRectangle(cornerRadius: 12).stroke(theme.palette.border))
            } else {
                // Run Pickers
                HStack(spacing: 12) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("BASELINE RUN")
                            .font(.system(size: 10, weight: .semibold, design: .monospaced))
                            .foregroundStyle(theme.palette.tertiaryText)
                        Picker("Baseline Run", selection: $baselineRunId) {
                            Text("Select baseline\u{2026}").tag("")
                            ForEach(runs) { run in
                                Text(runPickerLabel(run)).tag(run.id)
                            }
                        }
                        .labelsHidden()
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)

                    Button {
                        let tmp = baselineRunId
                        baselineRunId = candidateRunId
                        candidateRunId = tmp
                    } label: {
                        Image(systemName: "arrow.left.arrow.right")
                    }
                    .buttonStyle(.vesper())
                    .help("Swap baseline and candidate")
                    .padding(.top, 14)

                    VStack(alignment: .leading, spacing: 4) {
                        Text("CANDIDATE RUN")
                            .font(.system(size: 10, weight: .semibold, design: .monospaced))
                            .foregroundStyle(theme.palette.tertiaryText)
                        Picker("Candidate Run", selection: $candidateRunId) {
                            Text("Select candidate\u{2026}").tag("")
                            ForEach(runs) { run in
                                Text(runPickerLabel(run)).tag(run.id)
                            }
                        }
                        .labelsHidden()
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .padding(14)
                .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))

                if baselineRunId.isEmpty || candidateRunId.isEmpty {
                    Text("Select both a baseline run and a candidate run to inspect deltas and side-by-side outputs.")
                        .vesperText(.body, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                        .padding(.vertical, 16)
                } else if baselineRunId == candidateRunId {
                    Text("Choose two different runs to compare.")
                        .vesperText(.body, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                        .padding(.vertical, 16)
                } else if loadingComparison && comparison == nil {
                    VStack(spacing: 10) {
                        SkeletonBar(height: 82)
                        SkeletonBar(height: 160)
                    }
                } else if let comparisonError {
                    QueryErrorView(message: comparisonError) {
                        Task { await loadComparisonIfReady() }
                    }
                } else if let comp = comparison {
                    comparisonKpiStrip(comp)
                    comparisonSummaryCounts(comp)

                    let baseOutputs = outputMap(for: baselineRunId)
                    let candOutputs = outputMap(for: candidateRunId)

                    LazyVStack(alignment: .leading, spacing: 12) {
                        ForEach(comp.cases) { item in
                            caseComparisonCard(
                                item: item,
                                baselineOutput: baseOutputs[item.caseId],
                                candidateOutput: candOutputs[item.caseId]
                            )
                        }
                    }
                }
            }
        }
    }

    private func comparisonKpiStrip(_ comp: EvalRunComparison) -> some View {
        let columns = [GridItem(.adaptive(minimum: 155), spacing: 12)]
        let latencyDeltaMs = Int64(comp.avgLatencyMsDelta.rounded())

        return LazyVGrid(columns: columns, spacing: 12) {
            deltaKpiCard(
                label: "Pass Rate Δ",
                delta: EvalsLogic.formatDeltaPercent(comp.passRateDelta),
                detail: "\(EvalsLogic.formatPercent(comp.baselineSummary.passRate)) → \(EvalsLogic.formatPercent(comp.candidateSummary.passRate))",
                tone: comp.passRateDelta > 0.0005 ? "done" : (comp.passRateDelta < -0.0005 ? "blocked" : "muted")
            )
            deltaKpiCard(
                label: "Avg Score Δ",
                delta: EvalsLogic.formatDeltaPercent(comp.avgScoreDelta),
                detail: "\(EvalsLogic.formatPercent(comp.baselineSummary.avgScore)) → \(EvalsLogic.formatPercent(comp.candidateSummary.avgScore))",
                tone: comp.avgScoreDelta > 0.0005 ? "done" : (comp.avgScoreDelta < -0.0005 ? "blocked" : "muted")
            )
            deltaKpiCard(
                label: "Latency Δ",
                delta: EvalsLogic.formatDeltaLatency(ms: latencyDeltaMs),
                detail: "\(EvalsLogic.formatLatency(ms: Int64(comp.baselineSummary.avgLatencyMs.rounded()))) → \(EvalsLogic.formatLatency(ms: Int64(comp.candidateSummary.avgLatencyMs.rounded())))",
                tone: latencyDeltaMs < 0 ? "done" : (latencyDeltaMs > 0 ? "blocked" : "muted")
            )
            deltaKpiCard(
                label: "Tokens Δ",
                delta: comp.totalTokensDelta > 0 ? "+\(comp.totalTokensDelta)" : "\(comp.totalTokensDelta)",
                detail: "\(comp.baselineSummary.totalTokens) → \(comp.candidateSummary.totalTokens)",
                tone: comp.totalTokensDelta < 0 ? "done" : (comp.totalTokensDelta > 0 ? "human" : "muted")
            )
            deltaKpiCard(
                label: "Cost Δ",
                delta: EvalsLogic.formatDeltaCostUSD(comp.estCostUsdDelta),
                detail: "\(EvalsLogic.formatCostUSD(comp.baselineSummary.totalEstCostUsd)) → \(EvalsLogic.formatCostUSD(comp.candidateSummary.totalEstCostUsd))",
                tone: comp.estCostUsdDelta < -0.00005 ? "done" : (comp.estCostUsdDelta > 0.00005 ? "blocked" : "muted")
            )
        }
    }

    private func deltaKpiCard(label: String, delta: String, detail: String, tone: String) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(label)
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.tertiaryText)
            Text(delta)
                .font(.system(size: 20, weight: .semibold, design: .monospaced))
                .monospacedDigit()
                .foregroundStyle(toneForeground(tone))
            Text(detail)
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.secondaryText)
                .lineLimit(1)
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
    }

    private func comparisonSummaryCounts(_ comp: EvalRunComparison) -> some View {
        HStack(spacing: 8) {
            evalBadge(label: "\(comp.improvedCount) Improved", tone: "done")
            evalBadge(label: "\(comp.regressedCount) Regressed", tone: "blocked")
            evalBadge(label: "\(comp.unchangedCount) Unchanged", tone: "muted")
            if comp.newCaseCount > 0 {
                evalBadge(label: "\(comp.newCaseCount) New", tone: "accent")
            }
            if comp.removedCaseCount > 0 {
                evalBadge(label: "\(comp.removedCaseCount) Removed", tone: "muted")
            }
            Spacer()
        }
    }

    private func caseComparisonCard(
        item: EvalCaseComparison,
        baselineOutput: String?,
        candidateOutput: String?
    ) -> some View {
        let tone = EvalsLogic.comparisonTone(for: item.status)
        let borderColor: Color = {
            switch tone {
            case "done": return theme.swiftUIColor("pill-done-fg", fallback: .green).opacity(0.45)
            case "blocked": return theme.swiftUIColor("pill-blocked-fg", fallback: .red).opacity(0.5)
            case "accent": return theme.palette.accent.opacity(0.45)
            default: return theme.palette.border
            }
        }()

        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                evalBadge(label: comparisonStatusLabel(item.status), tone: tone)
                Text(item.caseName.isEmpty ? item.caseId : item.caseName)
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                Spacer()
                Text("Score \(EvalsLogic.formatPercent(item.baselineScore)) → \(EvalsLogic.formatPercent(item.candidateScore)) (\(EvalsLogic.formatDeltaPercent(item.scoreDelta)))")
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(toneForeground(tone))
                Text(EvalsLogic.formatDeltaLatency(ms: item.latencyDeltaMs))
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(theme.palette.tertiaryText)
                Text(EvalsLogic.formatDeltaCostUSD(item.estCostDeltaUsd))
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(theme.palette.tertiaryText)
            }

            HStack(alignment: .top, spacing: 12) {
                diffOutputColumn(
                    title: "BASELINE",
                    passed: item.baselinePassed,
                    output: baselineOutput,
                    highlightTone: nil
                )
                diffOutputColumn(
                    title: "CANDIDATE",
                    passed: item.candidatePassed,
                    output: candidateOutput,
                    highlightTone: tone == "muted" ? nil : tone
                )
            }
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(borderColor))
    }

    private func diffOutputColumn(
        title: String,
        passed: Bool?,
        output: String?,
        highlightTone: String?
    ) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Text(title)
                    .font(.system(size: 10, weight: .semibold, design: .monospaced))
                    .foregroundStyle(theme.palette.tertiaryText)
                if let passed {
                    TonePill(label: passed ? "PASS" : "FAIL", tone: passed ? "done" : "blocked")
                } else {
                    evalBadge(label: "N/A", tone: "muted")
                }
                Spacer()
            }

            let text = output ?? ""
            Text(text.isEmpty ? "(no output)" : text)
                .font(.system(size: theme.pointSize(.small), design: .monospaced))
                .foregroundStyle(text.isEmpty ? theme.palette.tertiaryText : theme.palette.text)
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(10)
                .background(
                    highlightTone.map { toneBackground($0).opacity(0.45) }
                        ?? theme.swiftUIColor("surface-sunken", fallback: theme.palette.background),
                    in: RoundedRectangle(cornerRadius: 8)
                )
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border.opacity(0.6)))
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    // MARK: - Data Loading & Mutations

    private func loadSuites(selectFirstIfNeeded: Bool) async {
        loadingSuites = true
        suitesError = nil
        guard let client = context.store.client else {
            suitesError = APIError.unauthorized.userMessage
            loadingSuites = false
            return
        }
        do {
            let resp = try await client.send(EvalsAPI.listSuites())
            suites = resp.suites
            if selectFirstIfNeeded, selectedSuiteId == nil || !suites.contains(where: { $0.id == selectedSuiteId }) {
                selectedSuiteId = suites.first?.id
            }
            loadingSuites = false
        } catch is CancellationError {
            return
        } catch {
            suitesError = (error as? APIError)?.userMessage ?? error.localizedDescription
            loadingSuites = false
        }
    }

    private func loadRunsForSelectedSuite() async {
        guard let suiteId = selectedSuiteId else {
            runs = []
            baselineRunId = ""
            candidateRunId = ""
            comparison = nil
            return
        }
        loadingRuns = true
        runsError = nil
        comparison = nil
        guard let client = context.store.client else {
            runsError = APIError.unauthorized.userMessage
            loadingRuns = false
            return
        }
        do {
            let resp = try await client.send(EvalsAPI.listRuns(suiteId: suiteId))
            runs = resp.runs
            if !runs.contains(where: { $0.id == baselineRunId }) {
                baselineRunId = runs.count >= 2 ? runs[1].id : (runs.first?.id ?? "")
            }
            if !runs.contains(where: { $0.id == candidateRunId }) || candidateRunId == baselineRunId {
                candidateRunId = runs.first(where: { $0.id != baselineRunId })?.id ?? ""
            }
            loadingRuns = false
        } catch is CancellationError {
            return
        } catch {
            runsError = (error as? APIError)?.userMessage ?? error.localizedDescription
            loadingRuns = false
        }
    }

    private func toggleExpandRun(_ runId: String) {
        if expandedRunIds.contains(runId) {
            expandedRunIds.remove(runId)
        } else {
            expandedRunIds.insert(runId)
            Task { await ensureRunDetailLoaded(runId: runId) }
        }
    }

    private func ensureRunDetailLoaded(runId: String) async {
        guard !runId.isEmpty, runDetailsById[runId] == nil, !loadingRunDetailIds.contains(runId) else { return }
        guard let client = context.store.client else { return }
        loadingRunDetailIds.insert(runId)
        defer { loadingRunDetailIds.remove(runId) }
        do {
            let detail = try await client.send(EvalsAPI.getRun(runId: runId))
            runDetailsById[runId] = detail
        } catch is CancellationError {
            return
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "evals.run.detail.err.\(runId)",
                    title: "Couldn\u{2019}t load run details",
                    description: (error as? APIError)?.userMessage,
                    tone: .error
                )
            )
        }
    }

    private func loadComparisonIfReady() async {
        guard !baselineRunId.isEmpty, !candidateRunId.isEmpty, baselineRunId != candidateRunId else {
            comparison = nil
            comparisonError = nil
            return
        }
        guard let client = context.store.client else {
            comparisonError = APIError.unauthorized.userMessage
            return
        }
        loadingComparison = true
        comparisonError = nil
        do {
            async let compTask = client.send(EvalsAPI.compareRuns(baselineId: baselineRunId, candidateId: candidateRunId))
            async let baseDetailTask: Void = ensureRunDetailLoaded(runId: baselineRunId)
            async let candDetailTask: Void = ensureRunDetailLoaded(runId: candidateRunId)
            let comp = try await compTask
            _ = await (baseDetailTask, candDetailTask)
            comparison = comp
            loadingComparison = false
        } catch is CancellationError {
            return
        } catch {
            comparisonError = (error as? APIError)?.userMessage ?? error.localizedDescription
            loadingComparison = false
        }
    }

    private func deleteSuite(_ suite: EvalSuite) {
        suitePendingDelete = nil
        guard let client = context.store.client else { return }
        Task {
            do {
                _ = try await client.send(EvalsAPI.deleteSuite(id: suite.id))
                suites.removeAll { $0.id == suite.id }
                if selectedSuiteId == suite.id {
                    selectedSuiteId = suites.first?.id
                }
                context.showToast(
                    ToastItemModel(id: "evals.suite.del.\(suite.id)", title: "Deleted \"\(suite.name)\"", tone: .neutral)
                )
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "evals.suite.del.err",
                        title: "Couldn\u{2019}t delete suite",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    private func removeCase(_ evalCase: EvalCase, from suite: EvalSuite) {
        guard let client = context.store.client else { return }
        let remaining = suite.cases.filter { $0.id != evalCase.id }
        Task {
            do {
                let updated = try await client.send(EvalsAPI.updateSuite(id: suite.id, cases: remaining))
                replaceSuite(updated)
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "evals.case.del.err",
                        title: "Couldn\u{2019}t remove case",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    private func deleteRun(_ run: EvalRun) {
        guard let client = context.store.client else { return }
        Task {
            do {
                _ = try await client.send(EvalsAPI.deleteRun(runId: run.id))
                runs.removeAll { $0.id == run.id }
                runDetailsById.removeValue(forKey: run.id)
                expandedRunIds.remove(run.id)
                if baselineRunId == run.id { baselineRunId = "" }
                if candidateRunId == run.id { candidateRunId = "" }
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "evals.run.del.err",
                        title: "Couldn\u{2019}t delete run",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    private func replaceSuite(_ updated: EvalSuite) {
        if let idx = suites.firstIndex(where: { $0.id == updated.id }) {
            suites[idx] = updated
        } else {
            suites.insert(updated, at: 0)
        }
    }

    // MARK: - Formatting & Styling Helpers

    private func outputMap(for runId: String) -> [String: String] {
        guard let detail = runDetailsById[runId] else { return [:] }
        var map: [String: String] = [:]
        for cr in detail.caseResults {
            map[cr.caseId] = cr.outputText
        }
        return map
    }

    private func runDisplayTitle(_ run: EvalRun) -> String {
        let trimmed = run.label.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty { return trimmed }
        if !run.model.isEmpty { return "\(run.harness) · \(run.model)" }
        return run.harness.isEmpty ? String(run.id.prefix(8)) : run.harness
    }

    private func runPickerLabel(_ run: EvalRun) -> String {
        "\(runDisplayTitle(run)) — \(EvalsLogic.formatPercent(run.summary.passRate))"
    }

    private func comparisonStatusLabel(_ status: String) -> String {
        switch status.lowercased() {
        case "improved": return "Improved"
        case "regressed": return "Regressed"
        case "new_case": return "New Case"
        case "removed_case": return "Removed"
        default: return "Unchanged"
        }
    }

    private func toneForeground(_ tone: String) -> Color {
        switch tone {
        case "done": return theme.swiftUIColor("pill-done-fg", fallback: .green)
        case "blocked": return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        case "human": return theme.swiftUIColor("pill-human-fg", fallback: .orange)
        case "accent": return theme.palette.accent
        default: return theme.palette.secondaryText
        }
    }

    private func toneBackground(_ tone: String) -> Color {
        switch tone {
        case "done": return theme.swiftUIColor("pill-done-bg", fallback: Color.green.opacity(0.12))
        case "blocked": return theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.12))
        case "human": return theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.12))
        case "accent": return theme.swiftUIColor("accent-soft", fallback: theme.palette.selected)
        default: return theme.swiftUIColor("surface-sunken", fallback: theme.palette.background)
        }
    }

    private func evalBadge(label: String, tone: String) -> some View {
        Text(label)
            .font(.system(size: theme.pointSize(.small), weight: .semibold))
            .foregroundStyle(toneForeground(tone))
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .background(toneBackground(tone), in: Capsule())
    }
}

// MARK: - New Eval Suite Sheet

private struct NewEvalSuiteSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let onCreated: (EvalSuite) -> Void

    @State private var name = ""
    @State private var description = ""
    @State private var saving = false
    @State private var errorMessage: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("New Eval Suite")
                    .vesperText(.heading, theme)
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper())
                    .keyboardShortcut(.cancelAction)
            }

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Suite Name")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextField("e.g. SQL Generation Regression Suite", text: $name)
                    .textFieldStyle(.roundedBorder)
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Description (optional)")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextField("What behavior or prompt set does this benchmark test?", text: $description)
                    .textFieldStyle(.roundedBorder)
            }

            HStack {
                Spacer()
                Button("Create Suite") {
                    createSuite()
                }
                .buttonStyle(.vesper(.primary))
                .disabled(saving || name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                .keyboardShortcut(.defaultAction)
            }
        }
        .padding(22)
        .frame(width: 440)
        .background(theme.palette.background)
    }

    private func createSuite() {
        guard let client = context.store.client, !saving else { return }
        saving = true
        errorMessage = nil
        let cleanName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanDesc = description.trimmingCharacters(in: .whitespacesAndNewlines)
        Task {
            defer { saving = false }
            do {
                let created = try await client.send(
                    EvalsAPI.createSuite(name: cleanName, description: cleanDesc, cases: [])
                )
                onCreated(created)
                dismiss()
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

// MARK: - Add Eval Case Sheet (with Assertion Builder)

private struct AddEvalCaseSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let suite: EvalSuite
    let onSaved: (EvalSuite) -> Void

    @State private var name = ""
    @State private var prompt = ""
    @State private var systemPrompt = ""
    @State private var expectedOutput = ""
    @State private var assertions: [EvalAssertion] = []

    // Assertion builder draft
    @State private var draftKind = "contains"
    @State private var draftValue = ""
    @State private var draftPath = ""
    @State private var draftMin = ""
    @State private var draftMax = ""

    @State private var saving = false
    @State private var errorMessage: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("Add Eval Case")
                    .vesperText(.heading, theme)
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper())
                    .keyboardShortcut(.cancelAction)
            }

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    VStack(alignment: .leading, spacing: 5) {
                        Text("Case Name")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        TextField("e.g. Valid JSON summary with key metrics", text: $name)
                            .textFieldStyle(.roundedBorder)
                    }

                    VStack(alignment: .leading, spacing: 5) {
                        Text("Prompt")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        TextEditor(text: $prompt)
                            .font(.system(size: theme.pointSize(.body)))
                            .frame(height: 84)
                            .scrollContentBackground(.hidden)
                            .padding(6)
                            .background(theme.swiftUIColor("surface-sunken", fallback: theme.palette.surface), in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
                    }

                    VStack(alignment: .leading, spacing: 5) {
                        Text("System Prompt (optional)")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        TextField("Optional system instruction", text: $systemPrompt)
                            .textFieldStyle(.roundedBorder)
                    }

                    VStack(alignment: .leading, spacing: 5) {
                        Text("Expected Output (optional, used for dry-run / reference)")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        TextEditor(text: $expectedOutput)
                            .font(.system(size: theme.pointSize(.small), design: .monospaced))
                            .frame(height: 68)
                            .scrollContentBackground(.hidden)
                            .padding(6)
                            .background(theme.swiftUIColor("surface-sunken", fallback: theme.palette.surface), in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
                    }

                    Divider().overlay(theme.palette.border)

                    // Assertion Builder
                    VStack(alignment: .leading, spacing: 8) {
                        Text("Assertions (\(assertions.count))")
                            .font(.system(size: theme.pointSize(.body), weight: .semibold))

                        HStack(spacing: 8) {
                            Picker("Kind", selection: $draftKind) {
                                ForEach(EvalsLogic.assertionKinds, id: \.self) { kind in
                                    Text(EvalsLogic.assertionKindLabel(kind)).tag(kind)
                                }
                            }
                            .labelsHidden()
                            .frame(width: 150)

                            if draftKind == "json_path_equals" {
                                TextField("$.status", text: $draftPath)
                                    .textFieldStyle(.roundedBorder)
                                    .frame(width: 120)
                            }

                            if needsValueField(draftKind) {
                                TextField(valuePlaceholder(draftKind), text: $draftValue)
                                    .textFieldStyle(.roundedBorder)
                            }

                            if needsMinField(draftKind) {
                                TextField("Min", text: $draftMin)
                                    .textFieldStyle(.roundedBorder)
                                    .frame(width: 72)
                            }

                            if needsMaxField(draftKind) {
                                TextField("Max", text: $draftMax)
                                    .textFieldStyle(.roundedBorder)
                                    .frame(width: 72)
                            }

                            Button("Add") {
                                appendDraftAssertion()
                            }
                            .buttonStyle(.vesper())
                        }

                        if !assertions.isEmpty {
                            VStack(alignment: .leading, spacing: 6) {
                                ForEach(Array(assertions.enumerated()), id: \.offset) { idx, a in
                                    HStack(spacing: 8) {
                                        Text(EvalsLogic.assertionKindLabel(a.kind))
                                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                            .foregroundStyle(theme.palette.accent)
                                        Text(assertionSummary(a))
                                            .font(.system(size: theme.pointSize(.small), design: .monospaced))
                                            .foregroundStyle(theme.palette.secondaryText)
                                            .lineLimit(1)
                                        Spacer()
                                        Button {
                                            assertions.remove(at: idx)
                                        } label: {
                                            Image(systemName: "xmark.circle.fill")
                                                .foregroundStyle(theme.palette.tertiaryText)
                                        }
                                        .buttonStyle(.plain)
                                    }
                                    .padding(.horizontal, 10)
                                    .padding(.vertical, 6)
                                    .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 6))
                                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
                                }
                            }
                        }
                    }
                }
            }

            HStack {
                Spacer()
                Button("Save Case") {
                    saveCase()
                }
                .buttonStyle(.vesper(.primary))
                .disabled(saving || prompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(22)
        .frame(width: 600, height: 560)
        .background(theme.palette.background)
    }

    private func needsValueField(_ kind: String) -> Bool {
        switch kind {
        case "contains", "not_contains", "regex", "exact", "json_path_equals", "rubric":
            return true
        default:
            return false
        }
    }

    private func needsMinField(_ kind: String) -> Bool {
        kind == "min_length" || kind == "word_count_range"
    }

    private func needsMaxField(_ kind: String) -> Bool {
        kind == "max_latency_ms" || kind == "max_tokens" || kind == "max_length" || kind == "word_count_range"
    }

    private func valuePlaceholder(_ kind: String) -> String {
        switch kind {
        case "regex": return "Regex pattern (e.g. \\d{4}-\\d{2}-\\d{2})"
        case "rubric": return "Rubric criterion (e.g. Must cite sources accurately)"
        case "json_path_equals": return "Expected value"
        default: return "Expected text"
        }
    }

    private func appendDraftAssertion() {
        let minVal = Double(draftMin.trimmingCharacters(in: .whitespacesAndNewlines)) ?? 0
        let maxVal = Double(draftMax.trimmingCharacters(in: .whitespacesAndNewlines)) ?? 0
        let assertion = EvalAssertion(
            kind: draftKind,
            value: draftValue.trimmingCharacters(in: .whitespacesAndNewlines),
            min: minVal,
            max: maxVal,
            path: draftPath.trimmingCharacters(in: .whitespacesAndNewlines),
            weight: 1.0
        )
        assertions.append(assertion)
        draftValue = ""
        draftPath = ""
        draftMin = ""
        draftMax = ""
    }

    private func assertionSummary(_ a: EvalAssertion) -> String {
        if a.kind == "json_valid" { return "output must be valid JSON" }
        if !a.path.isEmpty { return "\(a.path) == \"\(a.value)\"" }
        if !a.value.isEmpty { return "\"\(a.value)\"" }
        if a.min > 0 && a.max > 0 { return "[\(Int(a.min)), \(Int(a.max))]" }
        if a.max > 0 { return "≤ \(Int(a.max))" }
        if a.min > 0 { return "≥ \(Int(a.min))" }
        return ""
    }

    private func saveCase() {
        guard let client = context.store.client, !saving else { return }
        saving = true
        errorMessage = nil

        let cleanPrompt = prompt.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let newCase = EvalCase(
            id: "",
            name: cleanName.isEmpty ? String(cleanPrompt.prefix(48)) : cleanName,
            prompt: cleanPrompt,
            systemPrompt: systemPrompt.trimmingCharacters(in: .whitespacesAndNewlines),
            expectedOutput: expectedOutput,
            assertions: assertions
        )

        var nextCases = suite.cases
        nextCases.append(newCase)

        Task {
            defer { saving = false }
            do {
                let updated = try await client.send(EvalsAPI.updateSuite(id: suite.id, cases: nextCases))
                onSaved(updated)
                dismiss()
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

// MARK: - Execute Benchmark Run Sheet

private enum EvalCodeModeChoice: String, CaseIterable, Identifiable {
    case personaDefault = "default"
    case enabled = "on"
    case disabled = "off"

    var id: String { rawValue }

    var label: String {
        switch self {
        case .personaDefault: return "Persona default"
        case .enabled: return "On (run_script)"
        case .disabled: return "Off (sequential MCP)"
        }
    }

    var overrideValue: Bool? {
        switch self {
        case .personaDefault: return nil
        case .enabled: return true
        case .disabled: return false
        }
    }
}

private struct ExecuteEvalRunSheet: View {
    private static let personasRequest = API.listPersonas()

    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let suite: EvalSuite
    let onCompleted: (EvalRunDetail) -> Void

    @State private var label = ""
    @State private var harness = "dry-run"
    @State private var model = ""
    @State private var effort = ""
    @State private var personaId = ""
    @State private var codeModeChoice: EvalCodeModeChoice = .personaDefault
    @State private var running = false
    @State private var errorMessage: String?

    private var isDryRun: Bool {
        harness.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() == "dry-run"
    }

    var body: some View {
        let personas = context.store.entry(Self.personasRequest).data?.personas ?? []
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Run Benchmark")
                        .vesperText(.heading, theme)
                    Text("\(suite.name) · \(suite.cases.count) case\(suite.cases.count == 1 ? "" : "s")")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                }
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper())
                    .keyboardShortcut(.cancelAction)
                    .disabled(running)
            }

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            VStack(alignment: .leading, spacing: 5) {
                Text("Run Label")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextField("e.g. v2-prompt-sonnet", text: $label)
                    .textFieldStyle(.roundedBorder)
            }

            HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 5) {
                    Text("Harness")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    Picker("Harness", selection: $harness) {
                        ForEach(EvalsLogic.availableHarnesses, id: \.self) { h in
                            Text(h).tag(h)
                        }
                    }
                    .labelsHidden()
                }
                .frame(maxWidth: .infinity, alignment: .leading)

                VStack(alignment: .leading, spacing: 5) {
                    Text("Effort")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    Picker("Effort", selection: $effort) {
                        Text("Default").tag("")
                        Text("Low").tag("low")
                        Text("Medium").tag("medium")
                        Text("High").tag("high")
                    }
                    .labelsHidden()
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }

            HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 5) {
                    Text("Persona")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    Picker("Persona", selection: $personaId) {
                        Text("Default persona").tag("")
                        ForEach(personas, id: \.id) { p in
                            Text(p.name).tag(p.id)
                        }
                    }
                    .labelsHidden()
                }
                .frame(maxWidth: .infinity, alignment: .leading)

                VStack(alignment: .leading, spacing: 5) {
                    Text("Code Mode")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    Picker("Code Mode", selection: $codeModeChoice) {
                        ForEach(EvalCodeModeChoice.allCases) { choice in
                            Text(choice.label).tag(choice)
                        }
                    }
                    .labelsHidden()
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }

            VStack(alignment: .leading, spacing: 5) {
                Text("Model (optional)")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextField("e.g. claude-sonnet-4, gpt-4.1, qwen2.5:14b", text: $model)
                    .textFieldStyle(.roundedBorder)
            }

            Text(
                isDryRun
                    ? "Dry-run scores each case's recorded expected output without invoking a runner."
                    : "Runs each case as a hidden chat turn through the Vesper runner and records reply, tokens, latency, and cost."
            )
            .vesperText(.small, theme)
            .foregroundStyle(theme.palette.secondaryText)

            HStack {
                if running {
                    ProgressView()
                        .controlSize(.small)
                    Text("Executing \(suite.cases.count) case\(suite.cases.count == 1 ? "" : "s")\u{2026}")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                }
                Spacer()
                Button("Run Benchmark") {
                    execute()
                }
                .buttonStyle(.vesper(.primary))
                .disabled(running)
                .keyboardShortcut(.defaultAction)
            }
        }
        .padding(22)
        .frame(width: 480)
        .background(theme.palette.background)
        .task {
            context.store.load(Self.personasRequest)
        }
    }

    private func execute() {
        guard let client = context.store.client, !running else { return }
        running = true
        errorMessage = nil

        let timeout: TimeInterval = isDryRun
            ? 30
            : max(300, TimeInterval(max(suite.cases.count, 1)) * 240)
        let selectedPersonaId = personaId.isEmpty ? nil : personaId
        let codeModeOverride = codeModeChoice.overrideValue

        Task {
            defer { running = false }
            do {
                let detail = try await client.send(
                    EvalsAPI.executeRun(
                        suiteId: suite.id,
                        label: label.trimmingCharacters(in: .whitespacesAndNewlines),
                        harness: harness,
                        model: model.trimmingCharacters(in: .whitespacesAndNewlines),
                        effort: effort,
                        personaId: selectedPersonaId,
                        codeMode: codeModeOverride
                    ),
                    timeout: timeout
                )
                context.showToast(
                    ToastItemModel(
                        id: "evals.run.done.\(detail.run.id)",
                        title: "Benchmark complete · \(EvalsLogic.formatPercent(detail.run.summary.passRate)) passed",
                        tone: detail.run.summary.failedCases == 0 ? .success : .neutral
                    )
                )
                onCompleted(detail)
                dismiss()
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}
