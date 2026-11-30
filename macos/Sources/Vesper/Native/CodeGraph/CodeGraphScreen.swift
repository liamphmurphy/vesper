import SwiftUI
import VesperCore

/// /codegraph: Native macOS Visual CodeGraph Explorer (Architecture Map, Blast Radius, Dead Code & Symbols).
struct CodeGraphScreen: View {
    typealias ExplorerMode = CodeGraphNav.Mode

    enum BlastSource: String, CaseIterable, Identifiable {
        case gitDiff = "git_diff"
        case files = "files"
        case symbol = "symbol"

        var id: String { rawValue }
        var label: String {
            switch self {
            case .gitDiff: return "Branch Git Diff"
            case .files: return "Changed Files"
            case .symbol: return "Symbol"
            }
        }
    }

    enum BlastSectionTab: String, CaseIterable, Identifiable {
        case direct = "direct"
        case transitive = "transitive"
        case files = "files"
        case tests = "tests"

        var id: String { rawValue }
        var label: String {
            switch self {
            case .direct: return "Hop 1 Callers"
            case .transitive: return "Hop 2+ Wave"
            case .files: return "Affected Files"
            case .tests: return "Impacted Tests"
            }
        }
    }

    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    // Core navigation & repo state
    @State private var repos: [CodeGraphRepo] = []
    @State private var selectedRepoId: String?
    @State private var mode: ExplorerMode = .architecture
    @State private var navSearch = ""
    @State private var loadingRepos = true
    @State private var reposError: String?

    // Architecture map state
    @State private var pathPrefix = ""
    @State private var customPrefixDraft = ""
    @State private var graphResult = PackageGraphResult()
    @State private var graphLayout = CodeGraphLayout()
    @State private var loadingGraph = false
    @State private var graphError: String?
    @State private var selectedPackageId: String?
    @State private var inspectorVisible = true
    @State private var packageSymbols: [CodeGraphSymbol] = []
    @State private var loadingPackageSymbols = false

    // Blast radius state
    @State private var blastSource: BlastSource = .gitDiff
    @State private var blastGitBase = "main"
    @State private var blastFilesText = ""
    @State private var blastSymbolName = ""
    @State private var blastContainerName = ""
    @State private var blastMaxDepth = 3
    @State private var blastResult: BlastRadiusResult?
    @State private var blastSectionTab: BlastSectionTab = .direct
    @State private var selectedBlastFile: String?
    @State private var loadingBlast = false
    @State private var blastError: String?

    // Dead symbols state
    @State private var deadResult = CodeGraphDeadSymbolsResult()
    @State private var deadLanguageFilter = ""
    @State private var deadIncludeTests = false
    @State private var deadSearchQuery = ""
    @State private var loadingDead = false
    @State private var deadError: String?

    // Symbol explorer state
    @State private var symbolQuery = ""
    @State private var symbolExportedOnly = false
    @State private var symbolResults: [CodeGraphSymbol] = []
    @State private var symbolTotal = 0
    @State private var loadingSymbols = false
    @State private var symbolsError: String?
    @State private var selectedSymbolKey: String?
    @State private var symbolTree: CodeGraphSymbolTreeResult?
    @State private var loadingDefinition = false
    @State private var definitionError: String?

    // Sheets & alerts
    @State private var addRepoSheetOpen = false
    @State private var repoPendingDelete: CodeGraphRepo?

    private static let quickPrefixes: [(label: String, value: String)] = [
        ("All", ""),
        ("server/internal", "server/internal"),
        ("macos/Sources", "macos/Sources"),
        ("web", "web"),
    ]

    private var selectedRepo: CodeGraphRepo? {
        guard let selectedRepoId else { return repos.first }
        return repos.first { $0.id == selectedRepoId } ?? repos.first
    }

    private var selectedPackageNode: CodeGraphPackageNode? {
        guard let selectedPackageId else { return nil }
        return graphResult.nodes.first { $0.id == selectedPackageId }
    }

    private var currentChrome: NativeChrome {
        let subtitle: String = {
            if let repo = selectedRepo {
                let branch = repo.currentBranch.isEmpty ? repo.defaultBranch : repo.currentBranch
                return "\(repo.name) · \(branch)"
            }
            return "Architecture & Blast Radius"
        }()

        let toolbarItems: [ShellToolbarItem] = [
            ShellToolbarItem(id: "codegraph.refresh", label: "Refresh", icon: "refresh", kind: .button, accent: false, showsLabel: false),
            ShellToolbarItem(id: "codegraph.open_dev", label: "Open /dev", icon: "terminal", kind: .button, accent: false, showsLabel: true),
            ShellToolbarItem(id: "codegraph.open_pr", label: "PR Workbench", icon: "pr", kind: .button, accent: false, showsLabel: true),
            ShellToolbarItem(id: "codegraph.add_repo", label: "Add Repo", icon: "plus", kind: .button, accent: true, showsLabel: true),
        ]

        return NativeChrome(
            title: "CodeGraph",
            subtitle: subtitle,
            toolbarItems: toolbarItems,
            navigator: CodeGraphNav.navModel(
                repos: repos,
                selectedRepoId: selectedRepo?.id,
                mode: mode,
                packages: graphResult.nodes,
                selectedPackageId: selectedPackageId,
                pathPrefix: pathPrefix,
                affectedFiles: blastResult?.affectedFiles ?? [],
                selectedBlastFile: selectedBlastFile,
                deadSymbols: deadResult.symbols,
                deadLanguageFilter: deadLanguageFilter,
                search: navSearch,
                loading: loadingRepos || loadingGraph || loadingDead
            )
        )
    }

    var body: some View {
        mainContent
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
                await loadRepos(selectFirstIfNeeded: true)
            }
            .task(id: "\(selectedRepo?.id ?? "")|\(pathPrefix)") {
                guard selectedRepo != nil else { return }
                await loadPackageGraph()
            }
            .task(id: "\(selectedRepo?.id ?? "")|\(selectedPackageId ?? "")") {
                guard let pkgId = selectedPackageId, selectedRepo != nil else {
                    packageSymbols = []
                    return
                }
                await loadPackageSymbols(prefix: pkgId)
            }
            .task(id: "\(mode.rawValue)|\(selectedRepo?.id ?? "")|\(deadIncludeTests)") {
                guard mode == .dead, selectedRepo != nil else { return }
                await loadDeadSymbols()
            }
            .task(id: "\(mode.rawValue)|\(selectedRepo?.id ?? "")|\(symbolExportedOnly)") {
                guard mode == .symbols, selectedRepo != nil else { return }
                await loadSymbolSearch()
            }
            .sheet(isPresented: $addRepoSheetOpen) {
                AddCodeGraphRepoSheet { created in
                    repos.append(created)
                    selectedRepoId = created.id
                    if !created.defaultBranch.isEmpty {
                        blastGitBase = created.defaultBranch
                    }
                    context.showToast(ToastItemModel(
                        id: "codegraph-add-\(created.id)",
                        title: "Added \(created.name)",
                        description: created.localPath,
                        tone: .success
                    ))
                }
                .environment(context)
                .environment(\.vesperTheme, theme)
            }
            .alert(
                "Remove Watched Repository?",
                isPresented: Binding(
                    get: { repoPendingDelete != nil },
                    set: { if !$0 { repoPendingDelete = nil } }
                ),
                presenting: repoPendingDelete
            ) { target in
                Button("Remove", role: .destructive) {
                    Task { await deleteRepo(target) }
                }
                Button("Cancel", role: .cancel) {
                    repoPendingDelete = nil
                }
            } message: { target in
                Text("Remove \"\(target.name)\" from CodeGraph Explorer? Local files on disk are not modified.")
            }
    }

    // MARK: - Command Routing

    private func handleCommand(_ command: NativeCommand) {
        if case .toolbarAction(let itemId, _) = command {
            switch itemId {
            case "codegraph.refresh":
                refreshActiveMode()
            case "codegraph.add_repo":
                addRepoSheetOpen = true
            case "codegraph.open_dev":
                context.navigate(CodeGraphLogic.devWorkspaceHref(repoPath: selectedRepo?.localPath))
            case "codegraph.open_pr":
                context.navigate(CodeGraphLogic.prWorkbenchHref())
            default:
                break
            }
            return
        }

        guard let action = CodeGraphNav.action(for: command) else { return }
        switch action {
        case .refresh:
            refreshActiveMode()
        case .addRepo:
            addRepoSheetOpen = true
        case .selectMode(let nextMode):
            mode = nextMode
        case .search(let query):
            navSearch = query
            if mode == .symbols {
                symbolQuery = query
                Task { await loadSymbolSearch() }
            } else if mode == .dead {
                deadSearchQuery = query
            }
        case .selectRepo(let id):
            selectedRepoId = id
            selectedPackageId = nil
            blastResult = nil
            symbolTree = nil
            if let repo = repos.first(where: { $0.id == id }), !repo.defaultBranch.isEmpty {
                blastGitBase = repo.defaultBranch
            }
        case .removeRepo(let id):
            repoPendingDelete = repos.first { $0.id == id && $0.isWatched }
        case .selectPackage(let id):
            selectedPackageId = id
            inspectorVisible = true
            if mode == .symbols {
                Task { await loadSymbolSearch(prefixOverride: id) }
            }
        case .runBlastBranchDiff:
            mode = .blast
            blastSource = .gitDiff
            if let def = selectedRepo?.defaultBranch, !def.isEmpty {
                blastGitBase = def
            }
            Task { await runBlastRadius() }
        case .runBlastSelectedPackage:
            guard let pkg = selectedPackageNode else { return }
            mode = .blast
            blastSource = .files
            blastFilesText = pkg.sampleFiles.joined(separator: "\n")
            Task { await runBlastRadius() }
        case .selectBlastFile(let path):
            selectedBlastFile = path
            blastSectionTab = .files
        case .selectDeadLanguage(let lang):
            deadLanguageFilter = lang
        }
    }

    private func refreshActiveMode() {
        Task {
            await loadRepos(selectFirstIfNeeded: false)
            switch mode {
            case .architecture:
                await loadPackageGraph()
                if let pkgId = selectedPackageId {
                    await loadPackageSymbols(prefix: pkgId)
                }
            case .blast:
                await runBlastRadius()
            case .dead:
                await loadDeadSymbols()
            case .symbols:
                await loadSymbolSearch()
            }
        }
    }

    // MARK: - Main Content Switcher

    @ViewBuilder
    private var mainContent: some View {
        if loadingRepos && repos.isEmpty {
            VStack(spacing: 12) {
                SkeletonBar(height: 36).frame(maxWidth: 320)
                SkeletonBar(height: 360)
            }
            .padding(28)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        } else if let reposError, repos.isEmpty {
            QueryErrorView(message: reposError) {
                Task { await loadRepos(selectFirstIfNeeded: true) }
            }
        } else if repos.isEmpty {
            emptyReposState
        } else {
            switch mode {
            case .architecture:
                architectureModeView
            case .blast:
                blastRadiusModeView
            case .dead:
                deadSymbolsModeView
            case .symbols:
                symbolsModeView
            }
        }
    }

    private var emptyReposState: some View {
        let p = theme.palette
        return VStack(spacing: 12) {
            Image(systemName: "point.3.connected.trianglepath.dotted")
                .font(.system(size: 32))
                .foregroundStyle(p.tertiaryText)
            Text("No local repositories configured")
                .vesperText(.heading, theme)
                .foregroundStyle(p.text)
            Text("Add a local git repository path to explore its package architecture, blast radius, dead symbols, and call graphs.")
                .vesperText(.small, theme)
                .foregroundStyle(p.secondaryText)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 380)
            Button {
                addRepoSheetOpen = true
            } label: {
                Label("Add Local Repo", systemImage: "plus")
                    .vesperText(.body, theme)
            }
            .buttonStyle(.borderedProminent)
            .tint(p.accent)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    // MARK: - Mode 1: Architecture Map

    private var architectureModeView: some View {
        let p = theme.palette
        return VStack(spacing: 0) {
            // Prefix filter bar
            HStack(spacing: 8) {
                ForEach(Self.quickPrefixes, id: \.label) { chip in
                    let active = pathPrefix == chip.value
                    Button {
                        pathPrefix = chip.value
                        customPrefixDraft = chip.value
                    } label: {
                        Text(chip.label)
                            .vesperText(.small, theme)
                            .fontWeight(active ? .semibold : .regular)
                            .padding(.horizontal, 10)
                            .padding(.vertical, 5)
                            .background(active ? p.selected : p.surface, in: Capsule())
                            .foregroundStyle(active ? p.accent : p.secondaryText)
                            .overlay(Capsule().strokeBorder(active ? p.accent.opacity(0.5) : p.border, lineWidth: 0.75))
                    }
                    .buttonStyle(.plain)
                }

                Spacer()

                HStack(spacing: 6) {
                    TextField("Custom prefix…", text: $customPrefixDraft)
                        .textFieldStyle(.plain)
                        .vesperText(.small, theme)
                        .frame(width: 170)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 4)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(p.border, lineWidth: 0.75))
                        .onSubmit {
                            pathPrefix = customPrefixDraft.trimmingCharacters(in: .whitespacesAndNewlines)
                        }

                    if !pathPrefix.isEmpty {
                        Button("Clear") {
                            pathPrefix = ""
                            customPrefixDraft = ""
                        }
                        .buttonStyle(.plain)
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                    }

                    if selectedPackageNode != nil {
                        Button {
                            withAnimation(.easeInOut(duration: 0.16)) {
                                inspectorVisible.toggle()
                            }
                        } label: {
                            Image(systemName: "sidebar.right")
                                .font(.system(size: 13))
                                .foregroundStyle(inspectorVisible ? p.accent : p.secondaryText)
                        }
                        .buttonStyle(.plain)
                        .help("Toggle Package Inspector")
                    }
                }
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 9)
            .background(p.background)

            Divider().overlay(p.border)

            // Canvas + Collapsible Inspector
            HStack(spacing: 0) {
                if loadingGraph && graphResult.nodes.isEmpty {
                    VStack(spacing: 12) {
                        ProgressView()
                        Text("Indexing package dependencies\u{2026}")
                            .vesperText(.small, theme)
                            .foregroundStyle(p.secondaryText)
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else if let graphError, graphResult.nodes.isEmpty {
                    QueryErrorView(message: graphError) {
                        Task { await loadPackageGraph() }
                    }
                } else {
                    CodeGraphCanvasView(
                        graph: graphResult,
                        layout: graphLayout,
                        searchQuery: navSearch,
                        selectedPackageId: $selectedPackageId
                    )
                }

                if inspectorVisible, let pkg = selectedPackageNode {
                    Divider().overlay(p.border)
                    packageInspectorPane(pkg)
                        .frame(width: 344)
                        .background(p.background)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private func packageInspectorPane(_ pkg: CodeGraphPackageNode) -> some View {
        let p = theme.palette
        let dangerColor = theme.swiftUIColor("state-blocked", fallback: Color(cssHex: "#DC2626") ?? .red)
        let neighborhood = CodeGraphLogic.neighborhood(of: pkg.id, edges: graphResult.edges)
        let cycles = CodeGraphLogic.cycles(containing: pkg.id, in: graphResult)
        let langColor = Color(cssHex: CodeGraphLogic.languageAccentHex(pkg.language)) ?? p.accent

        return ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                // Header
                VStack(alignment: .leading, spacing: 6) {
                    HStack(alignment: .top) {
                        VStack(alignment: .leading, spacing: 3) {
                            HStack(spacing: 6) {
                                Circle().fill(langColor).frame(width: 8, height: 8)
                                Text(pkg.name)
                                    .vesperText(.heading, theme)
                                    .foregroundStyle(p.text)
                            }
                            Text(pkg.dir)
                                .font(.system(size: 11, design: .monospaced))
                                .foregroundStyle(p.secondaryText)
                                .textSelection(.enabled)
                        }
                        Spacer()
                        Button {
                            selectedPackageId = nil
                        } label: {
                            Image(systemName: "xmark")
                                .font(.system(size: 11, weight: .semibold))
                                .foregroundStyle(p.secondaryText)
                        }
                        .buttonStyle(.plain)
                    }

                    HStack(spacing: 8) {
                        metaChip(CodeGraphLogic.languageLabel(pkg.language), tint: langColor)
                        metaChip("\(pkg.fileCount) files", tint: p.secondaryText)
                        metaChip("\(pkg.symbolCount) symbols", tint: p.secondaryText)
                        if pkg.inCycle {
                            metaChip("In Cycle", tint: dangerColor)
                        }
                    }

                    if !pkg.sampleFiles.isEmpty {
                        Button {
                            traceBlastRadius(files: pkg.sampleFiles)
                        } label: {
                            Label("Trace Package Blast Radius", systemImage: "bolt.fill")
                                .vesperText(.small, theme)
                                .frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(p.accent)
                        .controlSize(.small)
                        .padding(.top, 4)
                    }
                }

                // Cycle chains
                if !cycles.isEmpty {
                    VStack(alignment: .leading, spacing: 6) {
                        sectionHeader("Circular Dependencies", badge: "\(cycles.count)", tint: dangerColor)
                        ForEach(Array(cycles.enumerated()), id: \.offset) { _, cycle in
                            Text(cycle.joined(separator: " → ") + " → " + (cycle.first ?? ""))
                                .font(.system(size: 11, design: .monospaced))
                                .foregroundStyle(dangerColor)
                                .padding(8)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .background(dangerColor.opacity(0.08), in: RoundedRectangle(cornerRadius: 6))
                                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(dangerColor.opacity(0.3), lineWidth: 0.75))
                        }
                    }
                }

                // Incoming dependents
                VStack(alignment: .leading, spacing: 6) {
                    sectionHeader("Incoming Dependents", badge: "\(neighborhood.incomingEdges.count)", tint: p.accent)
                    if neighborhood.incomingEdges.isEmpty {
                        Text("No internal packages depend on this package.")
                            .vesperText(.small, theme)
                            .foregroundStyle(p.tertiaryText)
                    } else {
                        ForEach(neighborhood.incomingEdges) { edge in
                            Button {
                                selectedPackageId = edge.from
                            } label: {
                                HStack {
                                    Text(edge.from)
                                        .font(.system(size: 11, design: .monospaced))
                                        .foregroundStyle(p.text)
                                        .lineLimit(1)
                                    Spacer()
                                    Text("\(edge.kind) · \(edge.weight)")
                                        .vesperText(.small, theme)
                                        .foregroundStyle(edge.inCycle ? dangerColor : p.tertiaryText)
                                }
                                .padding(.horizontal, 8)
                                .padding(.vertical, 5)
                                .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }

                // Outgoing dependencies
                VStack(alignment: .leading, spacing: 6) {
                    sectionHeader("Outgoing Dependencies", badge: "\(neighborhood.outgoingEdges.count)", tint: p.secondaryText)
                    if neighborhood.outgoingEdges.isEmpty {
                        Text("Leaf package (no internal dependencies).")
                            .vesperText(.small, theme)
                            .foregroundStyle(p.tertiaryText)
                    } else {
                        ForEach(neighborhood.outgoingEdges) { edge in
                            Button {
                                selectedPackageId = edge.to
                            } label: {
                                HStack {
                                    Text(edge.to)
                                        .font(.system(size: 11, design: .monospaced))
                                        .foregroundStyle(p.text)
                                        .lineLimit(1)
                                    Spacer()
                                    Text("\(edge.kind) · \(edge.weight)")
                                        .vesperText(.small, theme)
                                        .foregroundStyle(edge.inCycle ? dangerColor : p.tertiaryText)
                                }
                                .padding(.horizontal, 8)
                                .padding(.vertical, 5)
                                .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }

                // Sample files
                if !pkg.sampleFiles.isEmpty {
                    VStack(alignment: .leading, spacing: 6) {
                        sectionHeader("Sample Files", badge: "\(pkg.sampleFiles.count)", tint: p.secondaryText)
                        ForEach(pkg.sampleFiles, id: \.self) { file in
                            HStack(spacing: 6) {
                                Text((file as NSString).lastPathComponent)
                                    .font(.system(size: 11, design: .monospaced))
                                    .foregroundStyle(p.text)
                                    .lineLimit(1)
                                Spacer()
                                Button("Blast") {
                                    traceBlastRadius(files: [file])
                                }
                                .buttonStyle(.plain)
                                .font(.system(size: 10.5, weight: .semibold))
                                .foregroundStyle(p.accent)
                            }
                            .padding(.horizontal, 8)
                            .padding(.vertical, 5)
                            .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                        }
                    }
                }

                // Live symbols inside package
                VStack(alignment: .leading, spacing: 6) {
                    sectionHeader("Symbols in Package", badge: "\(packageSymbols.count)", tint: p.accent)
                    if loadingPackageSymbols {
                        ProgressView().controlSize(.small)
                    } else if packageSymbols.isEmpty {
                        Text("No indexed symbols in this directory.")
                            .vesperText(.small, theme)
                            .foregroundStyle(p.tertiaryText)
                    } else {
                        ForEach(packageSymbols.prefix(40)) { sym in
                            HStack(spacing: 6) {
                                VStack(alignment: .leading, spacing: 2) {
                                    HStack(spacing: 5) {
                                        Text(sym.qualifiedName)
                                            .font(.system(size: 11.5, weight: .medium, design: .monospaced))
                                            .foregroundStyle(p.text)
                                            .lineLimit(1)
                                        metaChip(sym.kind, tint: p.secondaryText)
                                    }
                                    Text("\((sym.file as NSString).lastPathComponent):\(sym.line)")
                                        .font(.system(size: 10, design: .monospaced))
                                        .foregroundStyle(p.tertiaryText)
                                }
                                Spacer()
                                Button {
                                    inspectSymbol(name: sym.name, container: sym.container, path: sym.file)
                                } label: {
                                    Image(systemName: "eye")
                                        .font(.system(size: 11))
                                        .foregroundStyle(p.secondaryText)
                                }
                                .buttonStyle(.plain)
                                .help("Inspect Symbol Definition & Callers")

                                Button {
                                    traceBlastRadius(symbol: sym.name, container: sym.container)
                                } label: {
                                    Image(systemName: "bolt.fill")
                                        .font(.system(size: 11))
                                        .foregroundStyle(p.accent)
                                }
                                .buttonStyle(.plain)
                                .help("Trace Blast Radius")
                            }
                            .padding(.horizontal, 8)
                            .padding(.vertical, 5)
                            .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                        }
                    }
                }
            }
            .padding(14)
        }
    }

    // MARK: - Mode 2: Transitive Blast Radius

    private var blastRadiusModeView: some View {
        let p = theme.palette
        return VStack(spacing: 0) {
            // Interactive control bar
            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 10) {
                    Picker("Source", selection: $blastSource) {
                        ForEach(BlastSource.allCases) { src in
                            Text(src.label).tag(src)
                        }
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .frame(maxWidth: 340)

                    HStack(spacing: 6) {
                        Text("Hops:")
                            .vesperText(.small, theme)
                            .foregroundStyle(p.secondaryText)
                        Picker("Hops", selection: $blastMaxDepth) {
                            ForEach(1...5, id: \.self) { depth in
                                Text("\(depth)").tag(depth)
                            }
                        }
                        .labelsHidden()
                        .frame(width: 64)
                    }

                    Spacer()

                    Button {
                        Task { await runBlastRadius() }
                    } label: {
                        Label(loadingBlast ? "Analyzing\u{2026}" : "Analyze Impact", systemImage: "bolt.fill")
                            .vesperText(.body, theme)
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(p.accent)
                    .disabled(loadingBlast)
                }

                // Source-specific input row
                switch blastSource {
                case .gitDiff:
                    HStack(spacing: 8) {
                        Text("Base Ref:")
                            .vesperText(.small, theme)
                            .foregroundStyle(p.secondaryText)
                        TextField("main", text: $blastGitBase)
                            .textFieldStyle(.plain)
                            .font(.system(size: 12, design: .monospaced))
                            .padding(.horizontal, 8)
                            .padding(.vertical, 5)
                            .frame(width: 220)
                            .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(p.border, lineWidth: 0.75))
                            .onSubmit { Task { await runBlastRadius() } }
                        Text("Diffs base…HEAD + working tree dirty files.")
                            .vesperText(.small, theme)
                            .foregroundStyle(p.tertiaryText)
                    }
                case .files:
                    VStack(alignment: .leading, spacing: 4) {
                        TextField("Comma or newline-separated repo-relative paths (e.g. server/internal/codegraph/analysis.go)", text: $blastFilesText, axis: .vertical)
                            .textFieldStyle(.plain)
                            .font(.system(size: 12, design: .monospaced))
                            .lineLimit(1...3)
                            .padding(.horizontal, 8)
                            .padding(.vertical, 6)
                            .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(p.border, lineWidth: 0.75))
                    }
                case .symbol:
                    HStack(spacing: 8) {
                        TextField("Symbol name (e.g. PackageGraph)", text: $blastSymbolName)
                            .textFieldStyle(.plain)
                            .font(.system(size: 12, design: .monospaced))
                            .padding(.horizontal, 8)
                            .padding(.vertical, 5)
                            .frame(width: 260)
                            .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(p.border, lineWidth: 0.75))
                            .onSubmit { Task { await runBlastRadius() } }

                        TextField("Container (optional, e.g. Index)", text: $blastContainerName)
                            .textFieldStyle(.plain)
                            .font(.system(size: 12, design: .monospaced))
                            .padding(.horizontal, 8)
                            .padding(.vertical, 5)
                            .frame(width: 220)
                            .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(p.border, lineWidth: 0.75))
                            .onSubmit { Task { await runBlastRadius() } }
                    }
                }
            }
            .padding(14)
            .background(p.background)

            Divider().overlay(p.border)

            if loadingBlast {
                VStack(spacing: 12) {
                    ProgressView()
                    Text("Tracing reverse references across the codebase\u{2026}")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if let blastError {
                QueryErrorView(message: blastError) {
                    Task { await runBlastRadius() }
                }
            } else if let result = blastResult {
                blastResultsDashboard(result)
            } else {
                VStack(spacing: 10) {
                    Image(systemName: "bolt.shield")
                        .font(.system(size: 30))
                        .foregroundStyle(p.tertiaryText)
                    Text("Transitive Blast Radius")
                        .vesperText(.heading, theme)
                        .foregroundStyle(p.text)
                    Text("Choose Branch Git Diff, Changed Files, or a Symbol and click Analyze Impact to see direct callers, transitive waves, and affected tests.")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                        .multilineTextAlignment(.center)
                        .frame(maxWidth: 420)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
    }

    private func blastResultsDashboard(_ result: BlastRadiusResult) -> some View {
        let p = theme.palette
        let riskColor = Color(cssHex: CodeGraphLogic.riskHex(result.riskLevel)) ?? p.accent

        return ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                // KPI Banner
                HStack(spacing: 12) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("RISK LEVEL")
                            .font(.system(size: 10, weight: .semibold))
                            .foregroundStyle(riskColor)
                        Text(CodeGraphLogic.riskLabel(result.riskLevel))
                            .font(.system(size: 20, weight: .bold))
                            .foregroundStyle(riskColor)
                    }
                    .padding(.horizontal, 14)
                    .padding(.vertical, 10)
                    .background(riskColor.opacity(0.12), in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(riskColor.opacity(0.35), lineWidth: 1))

                    kpiTile(label: "Impact Score", value: "\(result.impactScore)", accent: riskColor)
                    kpiTile(label: "Seed Symbols", value: "\(result.seedSymbols.count)", accent: p.text)
                    kpiTile(label: "Direct Callers", value: "\(result.directCallers.count)", accent: p.accent)
                    kpiTile(label: "Transitive Wave", value: "\(result.transitiveImpact.count)", accent: p.secondaryText)
                    kpiTile(label: "Affected Tests", value: "\(result.affectedTests.count)", accent: theme.swiftUIColor("state-done", fallback: .green))
                }

                // Section tab bar
                HStack(spacing: 8) {
                    ForEach(BlastSectionTab.allCases) { tab in
                        let active = blastSectionTab == tab
                        let count: Int = {
                            switch tab {
                            case .direct: return result.directCallers.count
                            case .transitive: return result.transitiveImpact.count
                            case .files: return result.affectedFiles.count
                            case .tests: return result.affectedTests.count
                            }
                        }()
                        Button {
                            blastSectionTab = tab
                        } label: {
                            HStack(spacing: 5) {
                                Text(tab.label)
                                    .vesperText(.small, theme)
                                    .fontWeight(active ? .semibold : .regular)
                                Text("\(count)")
                                    .font(.system(size: 10.5, weight: .semibold, design: .monospaced))
                                    .padding(.horizontal, 5)
                                    .padding(.vertical, 1)
                                    .background(active ? p.accent.opacity(0.18) : p.border.opacity(0.4), in: Capsule())
                            }
                            .padding(.horizontal, 10)
                            .padding(.vertical, 6)
                            .background(active ? p.selected : p.surface, in: RoundedRectangle(cornerRadius: 7))
                            .foregroundStyle(active ? p.accent : p.secondaryText)
                            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(active ? p.accent.opacity(0.5) : p.border, lineWidth: 0.75))
                        }
                        .buttonStyle(.plain)
                    }
                    Spacer()
                    Button {
                        context.navigate(CodeGraphLogic.devWorkspaceHref(repoPath: selectedRepo?.localPath))
                    } label: {
                        Label("Open in /dev", systemImage: "terminal")
                            .vesperText(.small, theme)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }

                // Tab body
                switch blastSectionTab {
                case .direct:
                    impactSymbolsList(result.directCallers, emptyText: "No Hop 1 direct callers found.")
                case .transitive:
                    impactSymbolsList(result.transitiveImpact, emptyText: "No Hop 2+ transitive callers within depth \(result.maxDepth).")
                case .files:
                    affectedFilesList(result.affectedFiles)
                case .tests:
                    impactedTestsView(result.affectedTests)
                }
            }
            .padding(16)
        }
    }

    private func impactSymbolsList(_ items: [BlastImpactSymbol], emptyText: String) -> some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 6) {
            if items.isEmpty {
                Text(emptyText)
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                    .padding(.vertical, 16)
            } else {
                ForEach(items) { item in
                    HStack(spacing: 10) {
                        metaChip("H\(item.hop)", tint: item.hop == 1 ? p.accent : p.secondaryText)
                        VStack(alignment: .leading, spacing: 2) {
                            HStack(spacing: 6) {
                                Text(item.qualifiedName)
                                    .font(.system(size: 12, weight: .semibold, design: .monospaced))
                                    .foregroundStyle(p.text)
                                Text("via \(item.viaSymbol)")
                                    .vesperText(.small, theme)
                                    .foregroundStyle(p.secondaryText)
                            }
                            Text("\(item.file):\(item.line)")
                                .font(.system(size: 11, design: .monospaced))
                                .foregroundStyle(p.tertiaryText)
                        }
                        Spacer()
                        metaChip(item.kind, tint: p.secondaryText)
                        Button("Inspect") {
                            inspectSymbol(name: item.symbol, container: item.container, path: item.file)
                        }
                        .buttonStyle(.plain)
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(p.accent)
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 8)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 7))
                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(p.rowBorder, lineWidth: 0.75))
                }
            }
        }
    }

    private func affectedFilesList(_ files: [BlastImpactFile]) -> some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 6) {
            if files.isEmpty {
                Text("No affected files.")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                    .padding(.vertical, 16)
            } else {
                ForEach(files) { file in
                    let isSelected = file.path == selectedBlastFile
                    HStack(spacing: 10) {
                        roleBadge(file.role)
                        metaChip("H\(file.minHop)", tint: file.minHop == 1 ? p.accent : p.secondaryText)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(file.path)
                                .font(.system(size: 12, weight: .medium, design: .monospaced))
                                .foregroundStyle(p.text)
                                .textSelection(.enabled)
                            if !file.triggerSymbols.isEmpty {
                                Text("Triggered by: \(file.triggerSymbols.prefix(5).joined(separator: ", "))")
                                    .vesperText(.small, theme)
                                    .foregroundStyle(p.tertiaryText)
                                    .lineLimit(1)
                            }
                        }
                        Spacer()
                        Text("\(file.referenceCount) ref\(file.referenceCount == 1 ? "" : "s")")
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(p.secondaryText)
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 8)
                    .background(isSelected ? p.selected : p.surface, in: RoundedRectangle(cornerRadius: 7))
                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(isSelected ? p.accent.opacity(0.6) : p.rowBorder, lineWidth: 0.75))
                }
            }
        }
    }

    private func impactedTestsView(_ tests: [String]) -> some View {
        let p = theme.palette
        let doneColor = theme.swiftUIColor("state-done", fallback: .green)
        let cmdHint = CodeGraphLogic.suggestedTestCommand(for: tests)

        return VStack(alignment: .leading, spacing: 10) {
            if let cmdHint {
                HStack(spacing: 10) {
                    Image(systemName: "terminal")
                        .foregroundStyle(doneColor)
                    Text(cmdHint)
                        .font(.system(size: 11.5, design: .monospaced))
                        .foregroundStyle(p.text)
                        .textSelection(.enabled)
                        .lineLimit(2)
                    Spacer()
                    Button("Copy") {
                        context.copyToClipboard(cmdHint)
                        context.showToast(ToastItemModel(id: "cg-copy-test", title: "Copied test command", tone: .success))
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    Button("Run in /dev") {
                        context.copyToClipboard(cmdHint)
                        context.navigate(CodeGraphLogic.devWorkspaceHref(repoPath: selectedRepo?.localPath))
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(p.accent)
                    .controlSize(.small)
                }
                .padding(10)
                .background(doneColor.opacity(0.08), in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(doneColor.opacity(0.3), lineWidth: 0.75))
            }

            if tests.isEmpty {
                Text("No test files directly reference the impacted symbols.")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                    .padding(.vertical, 12)
            } else {
                ForEach(tests, id: \.self) { testPath in
                    HStack(spacing: 8) {
                        Image(systemName: "checkmark.shield")
                            .foregroundStyle(doneColor)
                        Text(testPath)
                            .font(.system(size: 12, design: .monospaced))
                            .foregroundStyle(p.text)
                            .textSelection(.enabled)
                        Spacer()
                        Button("Copy Path") {
                            context.copyToClipboard(testPath)
                        }
                        .buttonStyle(.plain)
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 7)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 7))
                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(p.rowBorder, lineWidth: 0.75))
                }
            }
        }
    }

    // MARK: - Mode 3: Dead Exported Symbols

    private var deadSymbolsModeView: some View {
        let p = theme.palette
        let needle = deadSearchQuery.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let langNeedle = deadLanguageFilter.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let filtered = deadResult.symbols.filter { sym in
            if !langNeedle.isEmpty {
                let l = sym.language.lowercased()
                if langNeedle == "ts" {
                    if l != "ts" && l != "js" && l != "typescript" { return false }
                } else if l != langNeedle {
                    return false
                }
            }
            if !needle.isEmpty {
                let hay = "\(sym.qualifiedName) \(sym.file) \(sym.signature) \(sym.kind)".lowercased()
                if !hay.contains(needle) { return false }
            }
            return true
        }

        return VStack(spacing: 0) {
            HStack(spacing: 12) {
                TextField("Filter dead symbols by name, file, or signature…", text: $deadSearchQuery)
                    .textFieldStyle(.plain)
                    .vesperText(.body, theme)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 6)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 7))
                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(p.border, lineWidth: 0.75))

                Toggle("Include Tests", isOn: $deadIncludeTests)
                    .toggleStyle(.checkbox)
                    .vesperText(.small, theme)

                Text("\(filtered.count) of \(deadResult.total)")
                    .font(.system(size: 11.5, design: .monospaced))
                    .foregroundStyle(p.secondaryText)
            }
            .padding(14)

            Divider().overlay(p.border)

            if loadingDead && deadResult.symbols.isEmpty {
                VStack(spacing: 10) {
                    ProgressView()
                    Text("Scanning exported symbols for zero external references\u{2026}")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if let deadError, deadResult.symbols.isEmpty {
                QueryErrorView(message: deadError) {
                    Task { await loadDeadSymbols() }
                }
            } else if filtered.isEmpty {
                VStack(spacing: 8) {
                    Image(systemName: "checkmark.seal")
                        .font(.system(size: 28))
                        .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                    Text("No unreferenced exported symbols")
                        .vesperText(.heading, theme)
                        .foregroundStyle(p.text)
                    Text("All exported symbols in this filter have at least one external reference.")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 6) {
                        ForEach(filtered) { sym in
                            let langColor = Color(cssHex: CodeGraphLogic.languageAccentHex(sym.language)) ?? p.secondaryText
                            HStack(alignment: .top, spacing: 10) {
                                VStack(alignment: .leading, spacing: 3) {
                                    HStack(spacing: 6) {
                                        Text(sym.qualifiedName)
                                            .font(.system(size: 12.5, weight: .semibold, design: .monospaced))
                                            .foregroundStyle(p.text)
                                        metaChip(sym.kind, tint: p.secondaryText)
                                        metaChip(CodeGraphLogic.languageLabel(sym.language), tint: langColor)
                                    }
                                    Text("\(sym.file):\(sym.line)")
                                        .font(.system(size: 11, design: .monospaced))
                                        .foregroundStyle(p.tertiaryText)
                                    if !sym.signature.isEmpty {
                                        Text(sym.signature)
                                            .font(.system(size: 11, design: .monospaced))
                                            .foregroundStyle(p.secondaryText)
                                            .lineLimit(2)
                                    }
                                }
                                Spacer()
                                Button {
                                    inspectSymbol(name: sym.symbol, container: sym.container, path: sym.file)
                                } label: {
                                    Label("Inspect Symbol", systemImage: "eye")
                                        .vesperText(.small, theme)
                                }
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                            }
                            .padding(.horizontal, 12)
                            .padding(.vertical, 9)
                            .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(p.rowBorder, lineWidth: 0.75))
                        }
                    }
                    .padding(14)
                }
            }
        }
    }

    // MARK: - Mode 4: Symbol & Implementer Explorer

    private var symbolsModeView: some View {
        let p = theme.palette
        return HStack(spacing: 0) {
            // Left search + ranked list
            VStack(spacing: 0) {
                VStack(spacing: 8) {
                    HStack(spacing: 6) {
                        Image(systemName: "magnifyingglass")
                            .foregroundStyle(p.tertiaryText)
                        TextField("Search symbols (e.g. Explorer, PackageGraph)…", text: $symbolQuery)
                            .textFieldStyle(.plain)
                            .vesperText(.body, theme)
                            .onSubmit { Task { await loadSymbolSearch() } }
                        if !symbolQuery.isEmpty {
                            Button {
                                symbolQuery = ""
                                Task { await loadSymbolSearch() }
                            } label: {
                                Image(systemName: "xmark.circle.fill")
                                    .foregroundStyle(p.tertiaryText)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                    .padding(.horizontal, 9)
                    .padding(.vertical, 6)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 7))
                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(p.border, lineWidth: 0.75))

                    HStack {
                        Toggle("Exported only", isOn: $symbolExportedOnly)
                            .toggleStyle(.checkbox)
                            .vesperText(.small, theme)
                        Spacer()
                        Text("\(symbolTotal) match\(symbolTotal == 1 ? "" : "es")")
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(p.tertiaryText)
                    }
                }
                .padding(12)

                Divider().overlay(p.border)

                if loadingSymbols && symbolResults.isEmpty {
                    ProgressView()
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else if let symbolsError, symbolResults.isEmpty {
                    QueryErrorView(message: symbolsError) {
                        Task { await loadSymbolSearch() }
                    }
                } else {
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 4) {
                            ForEach(symbolResults) { sym in
                                let isSelected = sym.id == selectedSymbolKey
                                Button {
                                    selectedSymbolKey = sym.id
                                    Task { await loadDefinition(symbol: sym.name, container: sym.container, path: sym.file) }
                                } label: {
                                    VStack(alignment: .leading, spacing: 3) {
                                        HStack(spacing: 6) {
                                            Text(sym.qualifiedName)
                                                .font(.system(size: 12, weight: .semibold, design: .monospaced))
                                                .foregroundStyle(isSelected ? p.accent : p.text)
                                                .lineLimit(1)
                                            Spacer()
                                            metaChip(sym.kind, tint: p.secondaryText)
                                        }
                                        Text("\(sym.file):\(sym.line)")
                                            .font(.system(size: 10.5, design: .monospaced))
                                            .foregroundStyle(p.tertiaryText)
                                            .lineLimit(1)
                                    }
                                    .padding(.horizontal, 10)
                                    .padding(.vertical, 7)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    .background(isSelected ? p.selected : Color.clear, in: RoundedRectangle(cornerRadius: 6))
                                }
                                .buttonStyle(.plain)
                            }
                        }
                        .padding(8)
                    }
                }
            }
            .frame(width: 340)

            Divider().overlay(p.border)

            // Right symbol tree detail
            symbolDetailPane
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    @ViewBuilder
    private var symbolDetailPane: some View {
        let p = theme.palette
        if loadingDefinition {
            VStack(spacing: 10) {
                ProgressView()
                Text("Resolving definition, implementers & callers\u{2026}")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if let definitionError {
            QueryErrorView(message: definitionError) {}
        } else if let tree = symbolTree {
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    // Top header
                    HStack(alignment: .top) {
                        VStack(alignment: .leading, spacing: 4) {
                            Text(tree.container.isEmpty ? tree.symbol : "\(tree.container).\(tree.symbol)")
                                .font(.system(size: 18, weight: .bold, design: .monospaced))
                                .foregroundStyle(p.text)
                            Text("\(tree.definitions.count) definition\(tree.definitions.count == 1 ? "" : "s") · \(tree.totalCallers) caller\(tree.totalCallers == 1 ? "" : "s") across \(tree.callerGroups.count) file\(tree.callerGroups.count == 1 ? "" : "s")")
                                .vesperText(.small, theme)
                                .foregroundStyle(p.secondaryText)
                        }
                        Spacer()
                        Button {
                            traceBlastRadius(symbol: tree.symbol, container: tree.container)
                        } label: {
                            Label("Trace Blast Radius", systemImage: "bolt.fill")
                                .vesperText(.small, theme)
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(p.accent)
                    }

                    // Definitions, Members & Implementers
                    ForEach(tree.definitions) { def in
                        let langColor = Color(cssHex: CodeGraphLogic.languageAccentHex(def.language)) ?? p.accent
                        VStack(alignment: .leading, spacing: 10) {
                            HStack(spacing: 8) {
                                metaChip(def.kind, tint: p.accent)
                                metaChip(CodeGraphLogic.languageLabel(def.language), tint: langColor)
                                if def.exported {
                                    metaChip("Exported", tint: theme.swiftUIColor("state-done", fallback: .green))
                                }
                                Text("\(def.file):\(def.line)")
                                    .font(.system(size: 11, design: .monospaced))
                                    .foregroundStyle(p.secondaryText)
                                    .textSelection(.enabled)
                                Spacer()
                                Button("Copy Location") {
                                    context.copyToClipboard("\(def.file):\(def.line)")
                                }
                                .buttonStyle(.plain)
                                .vesperText(.small, theme)
                                .foregroundStyle(p.secondaryText)
                            }

                            if !def.signature.isEmpty {
                                Text(def.signature)
                                    .font(.system(size: 12, design: .monospaced))
                                    .foregroundStyle(p.text)
                                    .textSelection(.enabled)
                                    .padding(10)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    .background(p.background, in: RoundedRectangle(cornerRadius: 6))
                                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(p.border, lineWidth: 0.75))
                            }

                            if !def.doc.isEmpty {
                                Text(def.doc)
                                    .vesperText(.body, theme)
                                    .foregroundStyle(p.secondaryText)
                            }

                            if !def.members.isEmpty {
                                VStack(alignment: .leading, spacing: 5) {
                                    sectionHeader("Declared Members", badge: "\(def.members.count)", tint: p.secondaryText)
                                    ForEach(def.members.prefix(30)) { member in
                                        Button {
                                            inspectSymbol(name: member.name, container: member.container, path: member.file)
                                        } label: {
                                            HStack {
                                                Text(member.name)
                                                    .font(.system(size: 11.5, weight: .medium, design: .monospaced))
                                                    .foregroundStyle(p.text)
                                                metaChip(member.kind, tint: p.secondaryText)
                                                Spacer()
                                                Text(":\(member.line)")
                                                    .font(.system(size: 10.5, design: .monospaced))
                                                    .foregroundStyle(p.tertiaryText)
                                            }
                                            .padding(.horizontal, 8)
                                            .padding(.vertical, 4)
                                            .background(p.background, in: RoundedRectangle(cornerRadius: 5))
                                        }
                                        .buttonStyle(.plain)
                                    }
                                }
                            }

                            if !def.implementers.isEmpty {
                                VStack(alignment: .leading, spacing: 5) {
                                    sectionHeader("Conforming Implementers", badge: "\(def.implementers.count)", tint: p.accent)
                                    ForEach(def.implementers) { impl in
                                        Button {
                                            inspectSymbol(name: impl.name, container: impl.container, path: impl.file)
                                        } label: {
                                            HStack {
                                                Text(impl.qualifiedName)
                                                    .font(.system(size: 11.5, weight: .semibold, design: .monospaced))
                                                    .foregroundStyle(p.accent)
                                                metaChip(impl.kind, tint: p.secondaryText)
                                                Spacer()
                                                Text("\(impl.file):\(impl.line)")
                                                    .font(.system(size: 10.5, design: .monospaced))
                                                    .foregroundStyle(p.tertiaryText)
                                            }
                                            .padding(.horizontal, 8)
                                            .padding(.vertical, 5)
                                            .background(p.background, in: RoundedRectangle(cornerRadius: 5))
                                        }
                                        .buttonStyle(.plain)
                                    }
                                }
                            }
                        }
                        .padding(14)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 9))
                        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(p.border, lineWidth: 0.75))
                    }

                    // File-grouped Callers
                    VStack(alignment: .leading, spacing: 8) {
                        sectionHeader("Callers by File", badge: "\(tree.totalCallers)", tint: p.accent)
                        if tree.callerGroups.isEmpty {
                            Text("No callers or references found for this symbol.")
                                .vesperText(.small, theme)
                                .foregroundStyle(p.tertiaryText)
                        } else {
                            ForEach(tree.callerGroups) { group in
                                VStack(alignment: .leading, spacing: 6) {
                                    HStack(spacing: 8) {
                                        roleBadge(group.role)
                                        Text(group.file)
                                            .font(.system(size: 12, weight: .semibold, design: .monospaced))
                                            .foregroundStyle(p.text)
                                            .textSelection(.enabled)
                                        Spacer()
                                        Text("\(group.references.count) ref\(group.references.count == 1 ? "" : "s")")
                                            .vesperText(.small, theme)
                                            .foregroundStyle(p.tertiaryText)
                                    }

                                    ForEach(group.references) { ref in
                                        VStack(alignment: .leading, spacing: 3) {
                                            HStack(spacing: 6) {
                                                Text("L\(ref.line)")
                                                    .font(.system(size: 10.5, weight: .semibold, design: .monospaced))
                                                    .foregroundStyle(p.accent)
                                                if !ref.caller.isEmpty {
                                                    Text(ref.caller)
                                                        .font(.system(size: 11, weight: .medium, design: .monospaced))
                                                        .foregroundStyle(p.secondaryText)
                                                }
                                                metaChip(ref.kind, tint: p.tertiaryText)
                                            }
                                            if !ref.snippet.isEmpty {
                                                Text(ref.snippet)
                                                    .font(.system(size: 11, design: .monospaced))
                                                    .foregroundStyle(p.text)
                                                    .lineLimit(2)
                                                    .textSelection(.enabled)
                                            }
                                        }
                                        .padding(.horizontal, 9)
                                        .padding(.vertical, 6)
                                        .frame(maxWidth: .infinity, alignment: .leading)
                                        .background(p.background, in: RoundedRectangle(cornerRadius: 6))
                                    }
                                }
                                .padding(10)
                                .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                                .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(p.rowBorder, lineWidth: 0.75))
                            }
                        }
                    }
                }
                .padding(18)
            }
        } else {
            VStack(spacing: 10) {
                Image(systemName: "text.magnifyingglass")
                    .font(.system(size: 30))
                    .foregroundStyle(p.tertiaryText)
                Text("Select a symbol to inspect")
                    .vesperText(.heading, theme)
                    .foregroundStyle(p.text)
                Text("View its signature, doc comment, declared members, conforming implementers, and file-grouped callers.")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                    .multilineTextAlignment(.center)
                    .frame(maxWidth: 360)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    // MARK: - Cross-Mode Jumps

    private func traceBlastRadius(files: [String]) {
        mode = .blast
        blastSource = .files
        blastFilesText = files.joined(separator: "\n")
        Task { await runBlastRadius() }
    }

    private func traceBlastRadius(symbol: String, container: String) {
        mode = .blast
        blastSource = .symbol
        blastSymbolName = symbol
        blastContainerName = container
        Task { await runBlastRadius() }
    }

    private func inspectSymbol(name: String, container: String, path: String) {
        mode = .symbols
        symbolQuery = name
        Task {
            await loadSymbolSearch()
            await loadDefinition(symbol: name, container: container, path: path)
        }
    }

    // MARK: - API Calls

    private func loadRepos(selectFirstIfNeeded: Bool) async {
        guard let client = context.store.client else {
            loadingRepos = false
            reposError = "Vesper server is not connected."
            return
        }
        loadingRepos = true
        reposError = nil
        do {
            let res = try await client.send(CodeGraphAPI.listRepos(), timeout: 20)
            repos = res.repos
            if selectFirstIfNeeded || selectedRepoId == nil || !repos.contains(where: { $0.id == selectedRepoId }) {
                selectedRepoId = repos.first?.id
                if let def = repos.first?.defaultBranch, !def.isEmpty {
                    blastGitBase = def
                }
            }
        } catch {
            reposError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
        loadingRepos = false
    }

    private func deleteRepo(_ repo: CodeGraphRepo) async {
        guard let client = context.store.client else { return }
        do {
            _ = try await client.send(CodeGraphAPI.deleteRepo(id: repo.id))
            repos.removeAll { $0.id == repo.id }
            if selectedRepoId == repo.id {
                selectedRepoId = repos.first?.id
            }
            context.showToast(ToastItemModel(id: "cg-del-\(repo.id)", title: "Removed \(repo.name)", tone: .neutral))
        } catch {
            context.showToast(ToastItemModel(
                id: "cg-del-err",
                title: "Could not remove repository",
                description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                tone: .error
            ))
        }
        repoPendingDelete = nil
    }

    private func loadPackageGraph() async {
        guard let client = context.store.client, let repo = selectedRepo else { return }
        loadingGraph = true
        graphError = nil
        do {
            let res = try await client.send(
                CodeGraphAPI.packageGraph(repo: repo.id, prefix: pathPrefix.isEmpty ? nil : pathPrefix),
                timeout: 30
            )
            updateRepoStats(res.repo)
            graphResult = res.graph
            graphLayout = CodeGraphLogic.layout(nodes: res.graph.nodes, edges: res.graph.edges)
            if let sel = selectedPackageId, !res.graph.nodes.contains(where: { $0.id == sel }) {
                selectedPackageId = nil
            }
        } catch {
            graphError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
        loadingGraph = false
    }

    private func loadPackageSymbols(prefix: String) async {
        guard let client = context.store.client, let repo = selectedRepo else { return }
        loadingPackageSymbols = true
        do {
            let res = try await client.send(
                CodeGraphAPI.searchSymbols(repo: repo.id, prefix: prefix, limit: 60),
                timeout: 20
            )
            packageSymbols = res.symbols.symbols
        } catch {
            packageSymbols = []
        }
        loadingPackageSymbols = false
    }

    private func runBlastRadius() async {
        guard let client = context.store.client, let repo = selectedRepo else { return }
        loadingBlast = true
        blastError = nil
        do {
            let input: BlastRadiusInput
            switch blastSource {
            case .gitDiff:
                let base = blastGitBase.trimmingCharacters(in: .whitespacesAndNewlines)
                input = BlastRadiusInput(repo: repo.id, gitBase: base.isEmpty ? repo.defaultBranch : base, maxDepth: blastMaxDepth)
            case .files:
                let parsedFiles = blastFilesText
                    .components(separatedBy: CharacterSet(charactersIn: ",\n"))
                    .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                    .filter { !$0.isEmpty }
                input = BlastRadiusInput(repo: repo.id, changedFiles: parsedFiles, maxDepth: blastMaxDepth)
            case .symbol:
                let sym = blastSymbolName.trimmingCharacters(in: .whitespacesAndNewlines)
                let cont = blastContainerName.trimmingCharacters(in: .whitespacesAndNewlines)
                input = BlastRadiusInput(
                    repo: repo.id,
                    symbol: sym.isEmpty ? nil : sym,
                    container: cont.isEmpty ? nil : cont,
                    maxDepth: blastMaxDepth
                )
            }
            let res = try await client.send(CodeGraphAPI.blastRadius(input), timeout: 30)
            updateRepoStats(res.repo)
            blastResult = res.blastRadius
        } catch {
            blastError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
        loadingBlast = false
    }

    private func loadDeadSymbols() async {
        guard let client = context.store.client, let repo = selectedRepo else { return }
        loadingDead = true
        deadError = nil
        do {
            let res = try await client.send(
                CodeGraphAPI.deadSymbols(
                    repo: repo.id,
                    prefix: pathPrefix.isEmpty ? nil : pathPrefix,
                    includeTests: deadIncludeTests,
                    limit: 300
                ),
                timeout: 30
            )
            updateRepoStats(res.repo)
            deadResult = res.dead
        } catch {
            deadError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
        loadingDead = false
    }

    private func loadSymbolSearch(prefixOverride: String? = nil) async {
        guard let client = context.store.client, let repo = selectedRepo else { return }
        loadingSymbols = true
        symbolsError = nil
        do {
            let effectivePrefix = prefixOverride ?? (pathPrefix.isEmpty ? nil : pathPrefix)
            let res = try await client.send(
                CodeGraphAPI.searchSymbols(
                    repo: repo.id,
                    query: symbolQuery.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : symbolQuery,
                    prefix: effectivePrefix,
                    exportedOnly: symbolExportedOnly,
                    limit: 100
                ),
                timeout: 20
            )
            updateRepoStats(res.repo)
            symbolResults = res.symbols.symbols
            symbolTotal = res.symbols.total
        } catch {
            symbolsError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
        loadingSymbols = false
    }

    private func loadDefinition(symbol: String, container: String, path: String) async {
        guard let client = context.store.client, let repo = selectedRepo else { return }
        loadingDefinition = true
        definitionError = nil
        do {
            let res = try await client.send(
                CodeGraphAPI.definition(
                    repo: repo.id,
                    symbol: symbol,
                    container: container.isEmpty ? nil : container,
                    path: path.isEmpty ? nil : path
                ),
                timeout: 20
            )
            symbolTree = res.tree
        } catch {
            definitionError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
        loadingDefinition = false
    }

    private func updateRepoStats(_ updated: CodeGraphRepo) {
        if let idx = repos.firstIndex(where: { $0.id == updated.id }) {
            repos[idx] = updated
        }
    }

    // MARK: - Small UI Helpers

    private func sectionHeader(_ title: String, badge: String, tint: Color) -> some View {
        HStack {
            Text(title)
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(theme.palette.secondaryText)
                .textCase(.uppercase)
            Spacer()
            Text(badge)
                .font(.system(size: 10.5, weight: .semibold, design: .monospaced))
                .foregroundStyle(tint)
                .padding(.horizontal, 6)
                .padding(.vertical, 2)
                .background(tint.opacity(0.12), in: Capsule())
        }
    }

    private func metaChip(_ text: String, tint: Color) -> some View {
        Text(text)
            .font(.system(size: 10, weight: .medium, design: .monospaced))
            .foregroundStyle(tint)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(tint.opacity(0.12), in: Capsule())
    }

    private func roleBadge(_ role: String) -> some View {
        let tint: Color = {
            switch CodeGraphLogic.roleTone(role) {
            case .danger: return theme.swiftUIColor("state-blocked", fallback: .red)
            case .accent: return theme.palette.accent
            case .warning: return Color.orange
            case .done: return theme.swiftUIColor("state-done", fallback: .green)
            default: return theme.palette.secondaryText
            }
        }()
        return metaChip(CodeGraphLogic.roleLabel(role), tint: tint)
    }

    private func kpiTile(label: String, value: String, accent: Color) -> some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 3) {
            Text(label)
                .vesperText(.small, theme)
                .foregroundStyle(p.secondaryText)
            Text(value)
                .font(.system(size: 18, weight: .bold, design: .monospaced))
                .foregroundStyle(accent)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(p.border, lineWidth: 0.75))
    }
}

// MARK: - Add Local Repo Sheet

private struct AddCodeGraphRepoSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let onAdded: (CodeGraphRepo) -> Void

    @State private var name = ""
    @State private var localPath = ""
    @State private var defaultBranch = "main"
    @State private var saving = false
    @State private var errorMessage: String?

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 14) {
            Text("Add Local Repository")
                .vesperText(.heading, theme)
                .foregroundStyle(p.text)

            Text("Register an absolute path to a local git checkout to explore its package architecture and blast radius.")
                .vesperText(.small, theme)
                .foregroundStyle(p.secondaryText)

            VStack(alignment: .leading, spacing: 6) {
                Text("Display Name (optional)")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                TextField("e.g. vesper", text: $name)
                    .textFieldStyle(.roundedBorder)
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Absolute Local Path")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                TextField("/Users/you/src/project", text: $localPath)
                    .textFieldStyle(.roundedBorder)
                    .font(.system(size: 12, design: .monospaced))
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Default Branch")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                TextField("main", text: $defaultBranch)
                    .textFieldStyle(.roundedBorder)
                    .font(.system(size: 12, design: .monospaced))
            }

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("state-blocked", fallback: .red))
            }

            HStack {
                Spacer()
                Button("Cancel") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button(saving ? "Adding\u{2026}" : "Add Repository") {
                    Task { await submit() }
                }
                .buttonStyle(.borderedProminent)
                .tint(p.accent)
                .keyboardShortcut(.defaultAction)
                .disabled(saving || localPath.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
            .padding(.top, 4)
        }
        .padding(20)
        .frame(width: 440)
        .background(p.background)
    }

    private func submit() async {
        guard let client = context.store.client else {
            errorMessage = "Vesper server is not connected."
            return
        }
        let trimmedPath = localPath.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedPath.isEmpty else { return }

        saving = true
        errorMessage = nil
        let trimmedName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedBranch = defaultBranch.trimmingCharacters(in: .whitespacesAndNewlines)
        let input = CodeGraphAddRepoInput(
            name: trimmedName.isEmpty ? nil : trimmedName,
            localPath: trimmedPath,
            defaultBranch: trimmedBranch.isEmpty ? "main" : trimmedBranch
        )
        do {
            let created = try await client.send(CodeGraphAPI.addRepo(input))
            onAdded(created)
            dismiss()
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
        saving = false
    }
}
