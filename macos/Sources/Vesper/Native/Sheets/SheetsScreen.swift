import AppKit
import SwiftUI
import UniformTypeIdentifiers
import VesperCore

/// Native Sheets screen: shows the workbook hub at `/sheets` and the interactive
/// spreadsheet editor when `/sheets/:id` is matched, sharing the workbook list so the
/// left native nav bar (`SheetsNav`) switches smoothly between hub, workbooks, and sheets.
struct SheetsScreen: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    @State private var workbooks: [SheetWorkbookSummary] = []
    @State private var loadingWorkbooks = true
    @State private var workbooksError: String?
    @State private var searchQuery = ""
    @State private var newWorkbookOpen = false
    @State private var deleteTarget: SheetWorkbookSummary?

    private var workbookId: String? {
        guard let raw = context.match.params["id"]?.trimmingCharacters(in: .whitespacesAndNewlines),
              !raw.isEmpty
        else { return nil }
        return raw
    }

    var body: some View {
        Group {
            if let workbookId {
                SheetsWorkbookEditorView(
                    workbookId: workbookId,
                    workbooks: workbooks,
                    searchQuery: $searchQuery,
                    onRefreshWorkbooks: { Task { await loadWorkbooks() } },
                    onNewWorkbook: { newWorkbookOpen = true },
                    onRequestDeleteWorkbook: { id in
                        if let wb = workbooks.first(where: { $0.id == id }) {
                            deleteTarget = wb
                        }
                    }
                )
                .id(workbookId)
            } else {
                SheetsHubView(
                    workbooks: workbooks,
                    loading: loadingWorkbooks,
                    errorMessage: workbooksError,
                    searchQuery: $searchQuery,
                    onReload: { Task { await loadWorkbooks() } },
                    onNewWorkbook: { newWorkbookOpen = true },
                    onRequestDelete: { deleteTarget = $0 },
                    onRequestDeleteById: { id in
                        if let wb = workbooks.first(where: { $0.id == id }) {
                            deleteTarget = wb
                        }
                    }
                )
            }
        }
        .task {
            await loadWorkbooks()
        }
        .onDisappear {
            context.onCommand = nil
        }
        .sheet(isPresented: $newWorkbookOpen) {
            NewWorkbookSheet { created in
                newWorkbookOpen = false
                Task { await loadWorkbooks() }
                context.navigate("/sheets/\(created.workbook.id)")
            }
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
        .confirmationDialog(
            "Delete workbook?",
            isPresented: Binding(
                get: { deleteTarget != nil },
                set: { if !$0 { deleteTarget = nil } }
            ),
            titleVisibility: .visible
        ) {
            Button("Delete", role: .destructive) {
                if let target = deleteTarget {
                    deleteTarget = nil
                    Task { await deleteWorkbook(target) }
                }
            }
            Button("Cancel", role: .cancel) {
                deleteTarget = nil
            }
        } message: {
            Text("This permanently deletes \"\(deleteTarget?.title ?? "")\" and all its sheets and proposals.")
        }
    }

    private func loadWorkbooks() async {
        guard let client = context.store.client else {
            workbooksError = APIError.unauthorized.userMessage
            loadingWorkbooks = false
            return
        }
        loadingWorkbooks = true
        workbooksError = nil
        do {
            let response = try await client.send(SheetsAPI.listWorkbooks(limit: 100))
            workbooks = response.workbooks
            loadingWorkbooks = false
        } catch is CancellationError {
            return
        } catch {
            workbooksError = (error as? APIError)?.userMessage ?? error.localizedDescription
            loadingWorkbooks = false
        }
    }

    private func deleteWorkbook(_ wb: SheetWorkbookSummary) async {
        guard let client = context.store.client else { return }
        do {
            _ = try await client.send(SheetsAPI.deleteWorkbook(id: wb.id))
            workbooks.removeAll { $0.id == wb.id }
            context.showToast(
                ToastItemModel(id: "sheets.delete.\(wb.id)", title: "Workbook deleted", tone: .success)
            )
            if workbookId == wb.id {
                context.navigate("/sheets")
            }
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "sheets.delete.err",
                    title: "Couldn\u{2019}t delete workbook",
                    description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                )
            )
        }
    }
}

// MARK: - Workbook Hub (/sheets)

private struct SheetsHubView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let workbooks: [SheetWorkbookSummary]
    let loading: Bool
    let errorMessage: String?
    @Binding var searchQuery: String
    let onReload: () -> Void
    let onNewWorkbook: () -> Void
    let onRequestDelete: (SheetWorkbookSummary) -> Void
    let onRequestDeleteById: (String) -> Void

    private var filteredWorkbooks: [SheetWorkbookSummary] {
        let q = searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return workbooks }
        return workbooks.filter { wb in
            wb.title.lowercased().contains(q)
                || wb.description.lowercased().contains(q)
                || wb.sheetNames.contains(where: { $0.lowercased().contains(q) })
        }
    }

    private var currentChrome: NativeChrome {
        NativeChrome(
            title: "Sheets",
            subtitle: "\(workbooks.count) \(workbooks.count == 1 ? "workbook" : "workbooks")",
            toolbarItems: [
                ShellToolbarItem(id: "sheets.refresh", label: "Refresh", icon: "refresh", kind: .button, accent: false, showsLabel: false),
                ShellToolbarItem(id: "sheets.new_workbook", label: "New Workbook", icon: "plus", kind: .button, accent: true, showsLabel: true),
            ],
            navigator: SheetsNav.navModel(
                workbooks: workbooks,
                search: searchQuery,
                loading: loading
            )
        )
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                if !searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    HStack(spacing: 8) {
                        Text("Filtered by \"\(searchQuery)\"")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        Button("Clear") { searchQuery = "" }
                            .buttonStyle(.vesper())
                    }
                }

                if loading && workbooks.isEmpty {
                    VStack(spacing: 12) {
                        SkeletonBar(height: 76)
                        SkeletonBar(height: 76)
                        SkeletonBar(height: 76)
                    }
                } else if let errorMessage {
                    QueryErrorView(message: errorMessage) {
                        onReload()
                    }
                } else if filteredWorkbooks.isEmpty {
                    emptyState
                } else {
                    workbookGrid
                }
            }
            .padding(24)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(theme.palette.background)
        .onChange(of: currentChrome, initial: true) { _, next in
            context.chrome = next
        }
        .onAppear {
            context.chrome = currentChrome
            context.onCommand = { command in handleCommand(command) }
        }
    }

    private func handleCommand(_ command: NativeCommand) {
        if case .toolbarAction(let itemId, _) = command {
            switch itemId {
            case "sheets.new_workbook":
                onNewWorkbook()
            case "sheets.refresh":
                onReload()
            default:
                break
            }
            return
        }
        guard let action = SheetsNav.action(for: command) else { return }
        switch action {
        case .newWorkbook:
            onNewWorkbook()
        case .refresh:
            onReload()
        case .search(let query):
            searchQuery = query
        case .openWorkbook(let id, let newTab):
            if newTab {
                context.openInNewTab("/sheets/\(id)")
            } else {
                context.navigate("/sheets/\(id)")
            }
        case .deleteWorkbook(let id):
            onRequestDeleteById(id)
        default:
            break
        }
    }

    private var emptyState: some View {
        VStack(spacing: 12) {
            Image(systemName: "tablecells")
                .font(.system(size: 32, weight: .light))
                .foregroundStyle(theme.palette.tertiaryText)
            Text(searchQuery.isEmpty ? "No workbooks yet" : "No matching workbooks")
                .vesperText(.heading, theme)
                .foregroundStyle(theme.palette.text)
            Text(
                searchQuery.isEmpty
                    ? "Create a spreadsheet with live formulas, CSV import/export, and persona proposal reviews."
                    : "Try clearing or broadening your search filter."
            )
            .vesperText(.body, theme)
            .foregroundStyle(theme.palette.secondaryText)
            .multilineTextAlignment(.center)
            .frame(maxWidth: 420)

            if searchQuery.isEmpty {
                Button {
                    onNewWorkbook()
                } label: {
                    Label("New Workbook", systemImage: "plus")
                }
                .buttonStyle(.vesper(.primary))
                .padding(.top, 4)
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 56)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).stroke(theme.palette.border))
    }

    private var workbookGrid: some View {
        let columns = [GridItem(.adaptive(minimum: 270), spacing: 14)]
        return LazyVGrid(columns: columns, spacing: 14) {
            ForEach(filteredWorkbooks) { wb in
                workbookCard(wb)
            }
        }
    }

    private func workbookCard(_ wb: SheetWorkbookSummary) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .top, spacing: 8) {
                Image(systemName: "tablecells.fill")
                    .font(.system(size: 15))
                    .foregroundStyle(theme.palette.accent)
                    .padding(.top, 2)

                VStack(alignment: .leading, spacing: 3) {
                    Text(wb.title)
                        .vesperText(.body, theme)
                        .fontWeight(.semibold)
                        .foregroundStyle(theme.palette.text)
                        .lineLimit(1)
                    if !wb.description.isEmpty {
                        Text(wb.description)
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                            .lineLimit(2)
                    }
                }

                Spacer(minLength: 4)

                TonePill(label: "v\(wb.version)", tone: "neutral")
            }

            HStack(spacing: 6) {
                Label(
                    "\(wb.sheetCount) \(wb.sheetCount == 1 ? "sheet" : "sheets")",
                    systemImage: "square.stack.3d.up"
                )
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.secondaryText)

                Spacer()

                Button {
                    onRequestDelete(wb)
                } label: {
                    Image(systemName: "trash")
                        .font(.system(size: 11))
                        .foregroundStyle(theme.palette.tertiaryText)
                }
                .buttonStyle(.plain)
                .help("Delete workbook")
            }

            if !wb.sheetNames.isEmpty {
                HStack(spacing: 5) {
                    ForEach(Array(wb.sheetNames.prefix(3)), id: \.self) { name in
                        Text(name)
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 4))
                            .overlay(RoundedRectangle(cornerRadius: 4).stroke(theme.palette.border))
                            .lineLimit(1)
                    }
                    if wb.sheetNames.count > 3 {
                        Text("+\(wb.sheetNames.count - 3)")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                }
            }
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
        .contentShape(RoundedRectangle(cornerRadius: 10))
        .onTapGesture {
            context.navigate("/sheets/\(wb.id)")
        }
        .contextMenu {
            Button("Open Workbook") {
                context.navigate("/sheets/\(wb.id)")
            }
            Button("Open in New Tab") {
                context.openInNewTab("/sheets/\(wb.id)")
            }
            Divider()
            Button("Delete Workbook", role: .destructive) {
                onRequestDelete(wb)
            }
        }
    }
}

// MARK: - Workbook Editor (/sheets/:id)

private struct SheetsWorkbookEditorView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let workbookId: String
    let workbooks: [SheetWorkbookSummary]
    @Binding var searchQuery: String
    let onRefreshWorkbooks: () -> Void
    let onNewWorkbook: () -> Void
    let onRequestDeleteWorkbook: (String) -> Void

    @State private var detail: SheetWorkbookDetail?
    @State private var loading = true
    @State private var saving = false
    @State private var errorMessage: String?

    @State private var activeSheetIndex = 0
    @State private var selectedCell = "A1"
    @State private var formulaInput = ""
    @State private var editingCellRef: String?
    @State private var inlineInput = ""

    @State private var livePreview: EvaluatedSheetCell?
    @State private var evaluatingPreview = false
    @State private var previewTask: Task<Void, Never>?

    @State private var expandedProposalIds: Set<String> = []
    @State private var busyProposalId: String?

    @State private var importCSVOpen = false
    @State private var newSheetOpen = false
    @State private var renameWorkbookOpen = false
    @State private var deleteConfirmOpen = false

    // Pillar 4: Bidirectional Data Layer state
    @State private var bindings: [SheetBaseBinding] = []
    @State private var feeds: [SheetDataFeed] = []
    @State private var charts: [SheetChartRecord] = []
    @State private var evaluatedCharts: [String: SheetEvaluatedChart] = [:]
    @State private var syncingBinding = false
    @State private var baseBindingOpen = false
    @State private var feedsImportOpen = false
    @State private var chartBuilderOpen = false
    @State private var editingChart: SheetChartRecord?
    @State private var studioOpen = false
    @State private var studioTab: StudioTab = .charts

    private enum StudioTab: String, CaseIterable {
        case charts = "Charts"
        case pivot = "Pivot Summary"
    }

    @FocusState private var formulaBarFocused: Bool
    @FocusState private var inlineFieldFocused: Bool

    private var activeBaseBinding: SheetBaseBinding? {
        guard let name = activeSheet?.name else { return nil }
        return bindings.first { $0.sheetName.caseInsensitiveCompare(name) == .orderedSame }
    }

    private var activeSheet: SheetTab? {
        guard let sheets = detail?.workbook.sheets, !sheets.isEmpty else { return nil }
        let idx = max(0, min(activeSheetIndex, sheets.count - 1))
        return sheets[idx]
    }

    private var activeEvaluatedSheet: EvaluatedSheetTab? {
        guard let evalSheets = detail?.evaluated.sheets, !evalSheets.isEmpty else { return nil }
        if let active = activeSheet,
           let matched = evalSheets.first(where: { $0.id == active.id || $0.name == active.name })
        {
            return matched
        }
        let idx = max(0, min(activeSheetIndex, evalSheets.count - 1))
        return evalSheets[idx]
    }

    private var selectedRawCell: SheetCell? {
        activeSheet?.cells[selectedCell]
    }

    private var selectedEvaluatedCell: EvaluatedSheetCell? {
        activeEvaluatedSheet?.cells[selectedCell]
    }

    private var pendingProposals: [SheetProposal] {
        (detail?.proposals ?? []).filter { $0.status == "pending" }
    }

    private var gridSize: (cols: Int, rows: Int) {
        guard let sheet = activeSheet else { return (cols: 12, rows: 30) }
        return SheetsLogic.gridDimensions(for: sheet, minCols: 12, minRows: 30)
    }

    private var currentChrome: NativeChrome {
        let title = detail?.workbook.title ?? "Sheets"
        let subtitle = detail.map { "Sheets \u{00B7} v\($0.workbook.version)" }
        return NativeChrome(
            title: title,
            subtitle: subtitle,
            toolbarItems: [
                ShellToolbarItem(id: "sheets.refresh", label: "Refresh", icon: "refresh", kind: .button, accent: false, showsLabel: false),
                ShellToolbarItem(id: "sheets.link_base", label: "Link Base", icon: "link", kind: .button, accent: false, showsLabel: true),
                ShellToolbarItem(id: "sheets.feeds_import", label: "Feeds & Import", icon: "download", kind: .button, accent: false, showsLabel: true),
                ShellToolbarItem(id: "sheets.charts", label: "Charts", icon: "activity", kind: .button, accent: studioOpen && studioTab == .charts, showsLabel: true),
                ShellToolbarItem(id: "sheets.pivot", label: "Pivot", icon: "table", kind: .button, accent: studioOpen && studioTab == .pivot, showsLabel: true),
                ShellToolbarItem(id: "sheets.export_csv", label: "Export CSV", icon: "upload", kind: .button, accent: false, showsLabel: false),
                ShellToolbarItem(id: "sheets.add_sheet", label: "Add Sheet", icon: "plus", kind: .button, accent: true, showsLabel: true),
            ],
            navigator: SheetsNav.navModel(
                workbooks: workbooks,
                search: searchQuery,
                activeWorkbook: detail?.workbook,
                activeSheetIndex: activeSheetIndex,
                pendingProposals: pendingProposals,
                loading: loading
            )
        )
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if loading && detail == nil {
                VStack(spacing: 12) {
                    SkeletonBar(height: 44)
                    SkeletonBar(height: 36)
                    SkeletonBar(height: 360)
                }
                .padding(24)
            } else if let errorMessage, detail == nil {
                QueryErrorView(message: errorMessage) {
                    Task { await loadWorkbook() }
                }
                .padding(24)
            } else if let detail {
                editorToolbar(detail)
                Divider().overlay(theme.palette.border)

                if let binding = activeBaseBinding {
                    liveBaseBanner(binding)
                    Divider().overlay(theme.palette.border)
                }

                formulaBar
                Divider().overlay(theme.palette.border)

                if !pendingProposals.isEmpty {
                    proposalsBanner
                    Divider().overlay(theme.palette.border)
                }

                HStack(spacing: 0) {
                    spreadsheetGrid
                        .frame(maxWidth: .infinity, maxHeight: .infinity)

                    if studioOpen {
                        Divider().overlay(theme.palette.border)
                        chartsAndPivotStudio(detail)
                            .frame(width: 400)
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)

                Divider().overlay(theme.palette.border)
                bottomTabBar(detail)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(theme.palette.background)
        .onChange(of: currentChrome, initial: true) { _, next in
            context.chrome = next
        }
        .onAppear {
            context.chrome = currentChrome
            context.onCommand = { command in handleCommand(command) }
        }
        .task(id: workbookId) {
            await loadWorkbook()
            await loadDataLayer()
        }
        .onDisappear {
            previewTask?.cancel()
        }
        .sheet(isPresented: $importCSVOpen) {
            ImportCSVSheet(defaultSheetName: activeSheet?.name ?? "Imported") { sheetName, csv in
                importCSVOpen = false
                Task { await importCSV(sheetName: sheetName, csv: csv) }
            }
            .environment(\.vesperTheme, theme)
        }
        .sheet(isPresented: $baseBindingOpen) {
            SheetsBaseBindingSheet(
                workbookId: workbookId,
                defaultSheetName: activeSheet?.name ?? "Base",
                bindings: $bindings
            ) { result in
                detail = result.workbook
                if let idx = result.workbook.workbook.sheets.firstIndex(where: {
                    $0.name.caseInsensitiveCompare(result.binding.sheetName) == .orderedSame
                }) {
                    activeSheetIndex = idx
                }
                selectedCell = "A1"
                formulaInput = activeSheet?.cells["A1"]?.raw ?? ""
                onRefreshWorkbooks()
                Task { await refreshAllEvaluatedCharts() }
            }
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
        .sheet(isPresented: $feedsImportOpen) {
            SheetsFeedsAndImportSheet(
                workbookId: workbookId,
                defaultSheetName: activeSheet?.name ?? "Transactions",
                feeds: $feeds
            ) { result in
                detail = result.workbook
                if let idx = result.workbook.workbook.sheets.firstIndex(where: {
                    $0.name.caseInsensitiveCompare(result.sheetName) == .orderedSame
                }) {
                    activeSheetIndex = idx
                }
                selectedCell = "A1"
                formulaInput = activeSheet?.cells["A1"]?.raw ?? ""
                onRefreshWorkbooks()
                Task { await refreshAllEvaluatedCharts() }
            }
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
        .sheet(isPresented: $chartBuilderOpen) {
            if let detail {
                SheetsChartBuilderSheet(
                    workbookId: workbookId,
                    sheets: detail.workbook.sheets,
                    evaluatedWorkbook: detail.evaluated,
                    defaultSheetName: activeSheet?.name ?? "",
                    existingChart: editingChart
                ) { saved in
                    chartBuilderOpen = false
                    editingChart = nil
                    if let idx = charts.firstIndex(where: { $0.id == saved.id }) {
                        charts[idx] = saved
                    } else {
                        charts.append(saved)
                    }
                    studioOpen = true
                    studioTab = .charts
                    Task { await refreshEvaluatedChart(chartId: saved.id) }
                }
                .environment(context)
                .environment(\.vesperTheme, theme)
            }
        }
        .sheet(isPresented: $newSheetOpen) {
            AddSheetModal(existingNames: (detail?.workbook.sheets ?? []).map(\.name)) { name in
                newSheetOpen = false
                Task { await addSheet(name: name) }
            }
            .environment(\.vesperTheme, theme)
        }
        .sheet(isPresented: $renameWorkbookOpen) {
            if let wb = detail?.workbook {
                RenameWorkbookModal(initialTitle: wb.title, initialDescription: wb.description) { title, desc in
                    renameWorkbookOpen = false
                    Task { await updateWorkbookMeta(title: title, description: desc) }
                }
                .environment(\.vesperTheme, theme)
            }
        }
        .confirmationDialog(
            "Delete workbook?",
            isPresented: $deleteConfirmOpen,
            titleVisibility: .visible
        ) {
            Button("Delete Workbook", role: .destructive) {
                Task { await deleteWorkbook() }
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("This permanently deletes \"\(detail?.workbook.title ?? "")\" and all its sheets.")
        }
    }

    // MARK: Native Shell Commands

    private func handleCommand(_ command: NativeCommand) {
        if case .toolbarAction(let itemId, _) = command {
            switch itemId {
            case "sheets.add_sheet":
                newSheetOpen = true
            case "sheets.link_base":
                baseBindingOpen = true
            case "sheets.feeds_import":
                feedsImportOpen = true
            case "sheets.charts":
                if studioOpen && studioTab == .charts {
                    studioOpen = false
                } else {
                    studioTab = .charts
                    studioOpen = true
                    Task { await refreshAllEvaluatedCharts() }
                }
            case "sheets.pivot":
                if studioOpen && studioTab == .pivot {
                    studioOpen = false
                } else {
                    studioTab = .pivot
                    studioOpen = true
                }
            case "sheets.import_csv":
                importCSVOpen = true
            case "sheets.export_csv":
                Task { await exportCurrentSheetCSV() }
            case "sheets.refresh":
                onRefreshWorkbooks()
                Task {
                    await loadWorkbook()
                    await loadDataLayer()
                }
            default:
                break
            }
            return
        }
        guard let action = SheetsNav.action(for: command) else { return }
        switch action {
        case .newWorkbook:
            onNewWorkbook()
        case .refresh:
            onRefreshWorkbooks()
            Task { await loadWorkbook() }
        case .addSheet:
            newSheetOpen = true
        case .importCSV:
            importCSVOpen = true
        case .exportCSV:
            Task { await exportCurrentSheetCSV() }
        case .search(let query):
            searchQuery = query
        case .openHub(let newTab):
            if newTab {
                context.openInNewTab("/sheets")
            } else {
                context.navigate("/sheets")
            }
        case .openWorkbook(let id, let newTab):
            if newTab {
                context.openInNewTab("/sheets/\(id)")
            } else {
                context.navigate("/sheets/\(id)")
            }
        case .deleteWorkbook(let id):
            if id == workbookId {
                deleteConfirmOpen = true
            } else {
                onRequestDeleteWorkbook(id)
            }
        case .selectSheet(let index):
            guard let sheets = detail?.workbook.sheets, sheets.indices.contains(index) else { return }
            activeSheetIndex = index
            selectedCell = "A1"
            editingCellRef = nil
            formulaInput = sheets[index].cells["A1"]?.raw ?? ""
            livePreview = nil
        case .focusProposal(let id):
            expandedProposalIds.insert(id)
        }
    }

    // MARK: Top Toolbar

    private func editorToolbar(_ detail: SheetWorkbookDetail) -> some View {
        let fmt = selectedRawCell?.format
        let activeKind = fmt?.kind ?? "auto"
        let isBold = fmt?.bold ?? false

        return ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                Button {
                    renameWorkbookOpen = true
                } label: {
                    HStack(spacing: 6) {
                        Text(detail.workbook.title)
                            .vesperText(.body, theme)
                            .fontWeight(.semibold)
                            .foregroundStyle(theme.palette.text)
                            .lineLimit(1)
                        Image(systemName: "pencil")
                            .font(.system(size: 10))
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                }
                .buttonStyle(.plain)
                .help("Rename workbook")

                TonePill(label: "v\(detail.workbook.version)", tone: "neutral")

                if saving {
                    ProgressView()
                        .controlSize(.small)
                }

                Divider().frame(height: 18)

                // Format buttons for selected cell
                HStack(spacing: 3) {
                    formatToggleButton(label: "Auto", active: activeKind == "auto" || activeKind.isEmpty) {
                        applyFormatKind("auto")
                    }
                    formatToggleButton(label: "123", active: activeKind == "number") {
                        applyFormatKind("number")
                    }
                    formatToggleButton(label: "$", active: activeKind == "currency") {
                        applyFormatKind("currency")
                    }
                    formatToggleButton(label: "%", active: activeKind == "percent") {
                        applyFormatKind("percent")
                    }
                    formatToggleButton(label: "B", active: isBold, boldLabel: true) {
                        toggleBoldFormat()
                    }
                }
                .padding(2)
                .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).stroke(theme.palette.border))

                Spacer(minLength: 8)

                Button {
                    deleteConfirmOpen = true
                } label: {
                    Image(systemName: "trash")
                }
                .buttonStyle(.vesper(.danger))
                .help("Delete workbook")
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 8)
        }
        .background(theme.palette.surface)
    }

    private func formatToggleButton(
        label: String,
        active: Bool,
        boldLabel: Bool = false,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Text(label)
                .font(.system(size: theme.pointSize(.small), weight: boldLabel ? .bold : .medium))
                .foregroundStyle(active ? theme.palette.accent : theme.palette.secondaryText)
                .padding(.horizontal, 7)
                .padding(.vertical, 4)
                .background(
                    active ? theme.palette.selected : Color.clear,
                    in: RoundedRectangle(cornerRadius: 5)
                )
        }
        .buttonStyle(.plain)
        .disabled(saving || activeSheet == nil)
    }

    // MARK: Live Knowledge Base Banner

    private func liveBaseBanner(_ binding: SheetBaseBinding) -> some View {
        let p = theme.palette
        return HStack(spacing: 10) {
            Image(systemName: "link.circle.fill")
                .font(.system(size: 13))
                .foregroundStyle(p.accent)

            Text("Linked to \"\(binding.baseName.isEmpty ? "Knowledge Base" : binding.baseName)\"")
                .vesperText(.small, theme)
                .fontWeight(.semibold)
                .foregroundStyle(p.text)
                .lineLimit(1)

            TonePill(label: binding.twoWay ? "Two-Way Sync" : "Read-Only", tone: binding.twoWay ? "done" : "neutral")

            if let ts = binding.lastSyncedAt, !ts.isEmpty {
                Text("\u{00B7} Last synced \(SheetTimestampFormatter.short(ts))")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                    .lineLimit(1)
            }

            Spacer(minLength: 8)

            if syncingBinding {
                ProgressView().controlSize(.mini)
            }

            Button {
                Task { await syncActiveBaseBinding(binding) }
            } label: {
                Label("Sync Now", systemImage: "arrow.triangle.2.circlepath")
            }
            .buttonStyle(.vesper())
            .disabled(syncingBinding)

            if let baseId = binding.baseId, !baseId.isEmpty {
                Button {
                    context.navigate(KnowledgeShellLogic.baseRoute(id: baseId))
                } label: {
                    Label("Open Base", systemImage: "arrow.up.right.square")
                }
                .buttonStyle(.vesper())
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 6)
        .background(p.accent.opacity(0.08))
    }

    // MARK: Charts & Pivot Studio Drawer

    private func chartsAndPivotStudio(_ detail: SheetWorkbookDetail) -> some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Picker("Studio", selection: $studioTab) {
                    ForEach(StudioTab.allCases, id: \.self) { tab in
                        Text(tab.rawValue).tag(tab)
                    }
                }
                .pickerStyle(.segmented)
                .labelsHidden()

                Button {
                    studioOpen = false
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(p.tertiaryText)
                }
                .buttonStyle(.plain)
                .help("Close studio")
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(p.surface)

            Divider().overlay(p.border)

            if studioTab == .charts {
                ScrollView {
                    VStack(alignment: .leading, spacing: 12) {
                        HStack {
                            Text("\(charts.count) \(charts.count == 1 ? "chart" : "charts")")
                                .vesperText(.small, theme)
                                .foregroundStyle(p.secondaryText)
                            Spacer()
                            Button {
                                editingChart = nil
                                chartBuilderOpen = true
                            } label: {
                                Label("Add Chart", systemImage: "plus")
                            }
                            .buttonStyle(.vesper(.primary))
                        }

                        if charts.isEmpty {
                            VStack(spacing: 8) {
                                Image(systemName: "chart.bar.xaxis")
                                    .font(.system(size: 26, weight: .light))
                                    .foregroundStyle(p.tertiaryText)
                                Text("No charts yet")
                                    .vesperText(.body, theme)
                                    .fontWeight(.medium)
                                Text("Create native Line, Bar, Stacked Bar, Area, Waterfall, or Pie charts bound live to this workbook.")
                                    .vesperText(.small, theme)
                                    .foregroundStyle(p.secondaryText)
                                    .multilineTextAlignment(.center)
                            }
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 32)
                            .padding(.horizontal, 12)
                            .background(p.background, in: RoundedRectangle(cornerRadius: 8))
                            .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                        } else {
                            ForEach(charts) { chart in
                                studioChartCard(chart)
                            }
                        }
                    }
                    .padding(12)
                }
            } else {
                ScrollView {
                    SheetsPivotDrawerView(
                        workbookId: workbookId,
                        activeSheetName: activeSheet?.name ?? "",
                        evaluatedSheet: activeEvaluatedSheet
                    )
                    .padding(12)
                }
            }
        }
        .background(p.surface)
    }

    private func studioChartCard(_ chart: SheetChartRecord) -> some View {
        let p = theme.palette
        let evaluated = evaluatedCharts[chart.id]

        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                Image(systemName: chart.chartType.sfSymbol)
                    .font(.system(size: 11))
                    .foregroundStyle(p.accent)
                Text(chart.title)
                    .vesperText(.body, theme)
                    .fontWeight(.semibold)
                    .lineLimit(1)
                TonePill(label: chart.sheetName, tone: "neutral")
                Spacer(minLength: 4)

                Button {
                    let snippet = """
                    ```sheet-chart
                    workbook_id: \(workbookId)
                    chart_id: \(chart.id)
                    title: \(chart.title)
                    ```
                    """
                    context.copyToClipboard(snippet)
                    context.showToast(ToastItemModel(
                        id: "sheets.chart.embed.\(chart.id)",
                        title: "Copied sheet-chart embed",
                        description: "Paste into any Knowledge page",
                        tone: .success
                    ))
                } label: {
                    Image(systemName: "doc.on.doc")
                        .font(.system(size: 11))
                        .foregroundStyle(p.secondaryText)
                }
                .buttonStyle(.plain)
                .help("Copy ```sheet-chart embed snippet")

                Button {
                    editingChart = chart
                    chartBuilderOpen = true
                } label: {
                    Image(systemName: "pencil")
                        .font(.system(size: 11))
                        .foregroundStyle(p.secondaryText)
                }
                .buttonStyle(.plain)
                .help("Edit chart")

                Button {
                    Task { await deleteChart(chart) }
                } label: {
                    Image(systemName: "trash")
                        .font(.system(size: 11))
                        .foregroundStyle(p.tertiaryText)
                }
                .buttonStyle(.plain)
                .help("Delete chart")
            }

            if let evaluated {
                SheetNativeChartView(evaluated: evaluated, height: 190, showLegend: true)
            } else {
                SkeletonBar(height: 170)
                    .task(id: chart.id) {
                        await refreshEvaluatedChart(chartId: chart.id)
                    }
            }
        }
        .padding(10)
        .background(p.background, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
    }

    // MARK: Formula Bar

    private var formulaBar: some View {
        let previewCell = livePreview ?? selectedEvaluatedCell
        let activeError = previewCell?.error

        return HStack(spacing: 8) {
            Text(selectedCell)
                .font(.system(size: theme.pointSize(.small), weight: .semibold, design: .monospaced))
                .foregroundStyle(theme.palette.text)
                .frame(minWidth: 46)
                .padding(.horizontal, 8)
                .padding(.vertical, 5)
                .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))

            Text("fx")
                .font(.system(size: theme.pointSize(.body), weight: .semibold, design: .serif))
                .italic()
                .foregroundStyle(theme.palette.tertiaryText)

            TextField("Enter value or formula (e.g. =SUM(B2:B10))", text: $formulaInput)
                .textFieldStyle(.plain)
                .font(.system(size: theme.pointSize(.body), design: .monospaced))
                .focused($formulaBarFocused)
                .onSubmit {
                    commitFormulaBar()
                }
                .onChange(of: formulaInput) { _, newValue in
                    scheduleLiveFormulaPreview(newValue)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 5)
                .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 6))
                .overlay(
                    RoundedRectangle(cornerRadius: 6)
                        .stroke(formulaBarFocused ? theme.palette.accent : theme.palette.border)
                )

            if let activeError, !activeError.isEmpty {
                TonePill(label: activeError, tone: "blocked")
            } else if evaluatingPreview {
                ProgressView()
                    .controlSize(.mini)
            } else if let previewCell,
                      formulaInput.trimmingCharacters(in: .whitespaces).hasPrefix("="),
                      !previewCell.display.isEmpty
            {
                HStack(spacing: 4) {
                    Text("=")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.tertiaryText)
                    Text(previewCell.display)
                        .font(.system(size: theme.pointSize(.small), weight: .medium, design: .monospaced))
                        .foregroundStyle(theme.palette.accent)
                        .lineLimit(1)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 4)
                .background(theme.palette.selected, in: RoundedRectangle(cornerRadius: 5))
            }

            Button {
                commitFormulaBar()
            } label: {
                Image(systemName: "checkmark")
            }
            .buttonStyle(.vesper(.primary))
            .disabled(saving || activeSheet == nil)
            .help("Commit cell value (Return)")
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 7)
        .background(theme.palette.surface)
    }

    // MARK: Pending Persona Proposals Banner

    private var proposalsBanner: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Image(systemName: "sparkles")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
                Text("\(pendingProposals.count) pending \(pendingProposals.count == 1 ? "proposal" : "proposals") for review")
                    .vesperText(.body, theme)
                    .fontWeight(.semibold)
                    .foregroundStyle(theme.palette.text)
                Spacer()
            }

            ForEach(pendingProposals) { proposal in
                proposalCard(proposal)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.08)))
    }

    private func proposalCard(_ proposal: SheetProposal) -> some View {
        let isExpanded = expandedProposalIds.contains(proposal.id)
        let isBusy = busyProposalId == proposal.id

        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                Button {
                    if isExpanded {
                        expandedProposalIds.remove(proposal.id)
                    } else {
                        expandedProposalIds.insert(proposal.id)
                    }
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                            .font(.system(size: 10, weight: .semibold))
                            .foregroundStyle(theme.palette.secondaryText)
                        Text(proposal.summary.isEmpty ? "Proposed sheet edits" : proposal.summary)
                            .vesperText(.body, theme)
                            .fontWeight(.medium)
                            .foregroundStyle(theme.palette.text)
                            .lineLimit(2)
                    }
                }
                .buttonStyle(.plain)

                TonePill(
                    label: "\(proposal.diff.count) \(proposal.diff.count == 1 ? "cell" : "cells")",
                    tone: "human"
                )

                Spacer()

                if isBusy {
                    ProgressView().controlSize(.small)
                }

                Button("Reject") {
                    Task { await rejectProposal(proposal) }
                }
                .buttonStyle(.vesper(.danger))
                .disabled(isBusy)

                Button("Apply") {
                    Task { await applyProposal(proposal) }
                }
                .buttonStyle(.vesper(.approve))
                .disabled(isBusy)
            }

            if isExpanded && !proposal.diff.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(Array(proposal.diff.prefix(40).enumerated()), id: \.offset) { _, diff in
                        HStack(spacing: 8) {
                            Text(diff.sheet.isEmpty ? diff.cell : "\(diff.sheet)!\(diff.cell)")
                                .font(.system(size: theme.pointSize(.small), weight: .semibold, design: .monospaced))
                                .foregroundStyle(theme.palette.text)
                                .frame(minWidth: 84, alignment: .leading)

                            TonePill(label: diff.kind, tone: diffTone(diff.kind))

                            Text(diffValueLabel(raw: diff.oldRaw, display: diff.oldDisplay))
                                .font(.system(size: theme.pointSize(.small), design: .monospaced))
                                .foregroundStyle(theme.palette.tertiaryText)
                                .lineLimit(1)

                            Image(systemName: "arrow.right")
                                .font(.system(size: 10))
                                .foregroundStyle(theme.palette.tertiaryText)

                            Text(diffValueLabel(raw: diff.newRaw, display: diff.newDisplay))
                                .font(.system(size: theme.pointSize(.small), weight: .medium, design: .monospaced))
                                .foregroundStyle(theme.palette.text)
                                .lineLimit(1)

                            Spacer()
                        }
                        .padding(.horizontal, 8)
                        .padding(.vertical, 3)
                        .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 4))
                    }
                    if proposal.diff.count > 40 {
                        Text("+\(proposal.diff.count - 40) more cell changes")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                            .padding(.leading, 8)
                    }
                }
            }
        }
        .padding(10)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
    }

    private func diffTone(_ kind: String) -> String {
        switch kind.lowercased() {
        case "added": return "done"
        case "removed": return "blocked"
        default: return "human"
        }
    }

    private func diffValueLabel(raw: String, display: String) -> String {
        if display.isEmpty && raw.isEmpty { return "\"\"" }
        if !display.isEmpty && display != raw { return "\"\(display)\" (\(raw))" }
        return "\"\(display.isEmpty ? raw : display)\""
    }

    // MARK: 2D Spreadsheet Grid

    private var spreadsheetGrid: some View {
        let dims = gridSize
        let rowHeaderWidth: CGFloat = 46
        let rowHeight: CGFloat = 28

        return ScrollView([.horizontal, .vertical]) {
            LazyVStack(alignment: .leading, spacing: 0, pinnedViews: [.sectionHeaders]) {
                Section(header: columnHeaderRow(cols: dims.cols, rowHeaderWidth: rowHeaderWidth)) {
                    ForEach(1...dims.rows, id: \.self) { row in
                        gridRow(
                            row: row,
                            cols: dims.cols,
                            rowHeaderWidth: rowHeaderWidth,
                            rowHeight: rowHeight
                        )
                    }
                }
            }
        }
        .background(theme.palette.background)
    }

    private func columnHeaderRow(cols: Int, rowHeaderWidth: CGFloat) -> some View {
        let selectedCoords = SheetsLogic.parseCellRef(selectedCell)
        return HStack(spacing: 0) {
            Text("")
                .frame(width: rowHeaderWidth, height: 26)
                .background(theme.palette.surface)
                .overlay(
                    Rectangle()
                        .stroke(theme.palette.border, lineWidth: 0.5)
                )

            ForEach(0..<cols, id: \.self) { col in
                let label = SheetsLogic.columnLabel(for: col)
                let width = columnWidth(for: label)
                let isSelectedCol = selectedCoords?.col == col

                Text(label)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold, design: .monospaced))
                    .foregroundStyle(isSelectedCol ? theme.palette.accent : theme.palette.secondaryText)
                    .frame(width: width, height: 26)
                    .background(isSelectedCol ? theme.palette.selected : theme.palette.surface)
                    .overlay(
                        Rectangle()
                            .stroke(theme.palette.border, lineWidth: 0.5)
                    )
            }
        }
    }

    private func gridRow(row: Int, cols: Int, rowHeaderWidth: CGFloat, rowHeight: CGFloat) -> some View {
        let selectedCoords = SheetsLogic.parseCellRef(selectedCell)
        let isSelectedRow = selectedCoords?.row == row

        return HStack(spacing: 0) {
            Text("\(row)")
                .font(.system(size: theme.pointSize(.small), weight: isSelectedRow ? .semibold : .regular, design: .monospaced))
                .foregroundStyle(isSelectedRow ? theme.palette.accent : theme.palette.tertiaryText)
                .frame(width: rowHeaderWidth, height: rowHeight)
                .background(isSelectedRow ? theme.palette.selected : theme.palette.surface)
                .overlay(
                    Rectangle()
                        .stroke(theme.palette.border, lineWidth: 0.5)
                )

            ForEach(0..<cols, id: \.self) { col in
                let colLabel = SheetsLogic.columnLabel(for: col)
                let ref = SheetsLogic.cellRef(col: col, row: row)
                let width = columnWidth(for: colLabel)
                gridCell(ref: ref, width: width, height: rowHeight)
            }
        }
    }

    private func gridCell(ref: String, width: CGFloat, height: CGFloat) -> some View {
        let evalCell = activeEvaluatedSheet?.cells[ref]
        let rawCell = activeSheet?.cells[ref]
        let isSelected = selectedCell == ref
        let isEditing = editingCellRef == ref
        let fmt = evalCell?.format ?? rawCell?.format
        let hasError = evalCell?.hasError ?? false
        let isFormula = evalCell?.isFormula ?? (rawCell?.raw.trimmingCharacters(in: .whitespaces).hasPrefix("=") ?? false)
        let alignment = cellAlignment(format: fmt, evaluated: evalCell)

        let bgColor: Color = {
            if hasError {
                return theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.12))
            }
            if isSelected {
                return theme.palette.selected
            }
            if isFormula {
                return theme.palette.accent.opacity(0.04)
            }
            return theme.palette.background
        }()

        let fgColor: Color = {
            if hasError {
                return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
            }
            return theme.palette.text
        }()

        return ZStack(alignment: alignment) {
            bgColor

            if isEditing {
                TextField("", text: $inlineInput)
                    .textFieldStyle(.plain)
                    .font(.system(size: theme.pointSize(.body), design: .monospaced))
                    .foregroundStyle(theme.palette.text)
                    .padding(.horizontal, 6)
                    .focused($inlineFieldFocused)
                    .onSubmit {
                        commitInlineEdit(ref: ref)
                    }
                    .onExitCommand {
                        editingCellRef = nil
                    }
            } else {
                let displayText = evalCell?.error ?? evalCell?.display ?? rawCell?.raw ?? ""
                Text(displayText)
                    .font(
                        .system(
                            size: theme.pointSize(.body),
                            weight: (fmt?.bold ?? false) ? .semibold : .regular,
                            design: (evalCell?.isNumeric ?? false) ? .monospaced : .default
                        )
                    )
                    .italic(fmt?.italic ?? false)
                    .foregroundStyle(fgColor)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .padding(.horizontal, 6)

                if isFormula && !hasError {
                    VStack {
                        HStack {
                            Spacer()
                            Circle()
                                .fill(theme.palette.accent.opacity(0.55))
                                .frame(width: 4, height: 4)
                                .padding(3)
                        }
                        Spacer()
                    }
                }
            }
        }
        .frame(width: width, height: height)
        .overlay(
            Rectangle()
                .stroke(
                    isSelected ? theme.palette.accent : theme.palette.rowBorder,
                    lineWidth: isSelected ? 1.5 : 0.5
                )
        )
        .contentShape(Rectangle())
        .onTapGesture(count: 2) {
            beginInlineEdit(ref: ref)
        }
        .onTapGesture(count: 1) {
            selectCell(ref)
        }
    }

    private func columnWidth(for label: String) -> CGFloat {
        if let custom = activeSheet?.columnWidths[label] {
            return CGFloat(max(64, min(360, custom)))
        }
        return 116
    }

    private func cellAlignment(format: SheetCellFormat?, evaluated: EvaluatedSheetCell?) -> Alignment {
        switch format?.align?.lowercased() {
        case "left": return .leading
        case "center": return .center
        case "right": return .trailing
        default:
            if evaluated?.isNumeric == true {
                return .trailing
            }
            return .leading
        }
    }

    // MARK: Bottom Multi-Sheet Tab Bar

    private func bottomTabBar(_ detail: SheetWorkbookDetail) -> some View {
        HStack(spacing: 6) {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 4) {
                    ForEach(Array(detail.workbook.sheets.enumerated()), id: \.element.id) { index, sheet in
                        let isActive = index == activeSheetIndex
                        Button {
                            switchToSheet(index: index)
                        } label: {
                            Text(sheet.name)
                                .font(.system(size: theme.pointSize(.small), weight: isActive ? .semibold : .regular))
                                .foregroundStyle(isActive ? theme.palette.accent : theme.palette.secondaryText)
                                .padding(.horizontal, 10)
                                .padding(.vertical, 5)
                                .background(
                                    isActive ? theme.palette.selected : Color.clear,
                                    in: RoundedRectangle(cornerRadius: 6)
                                )
                                .overlay(
                                    RoundedRectangle(cornerRadius: 6)
                                        .stroke(isActive ? theme.palette.accent.opacity(0.4) : theme.palette.border)
                                )
                        }
                        .buttonStyle(.plain)
                    }

                    Button {
                        newSheetOpen = true
                    } label: {
                        Image(systemName: "plus")
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(theme.palette.secondaryText)
                            .padding(.horizontal, 8)
                            .padding(.vertical, 5)
                            .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
                    }
                    .buttonStyle(.plain)
                    .help("Add sheet")
                }
            }

            Spacer()

            if let sheet = activeSheet {
                Text("\(sheet.cells.count) populated \u{00B7} \(gridSize.cols)\u{00D7}\(gridSize.rows)")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.tertiaryText)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 7)
        .background(theme.palette.surface)
    }

    // MARK: Selection & Editing Helpers

    private func selectCell(_ ref: String) {
        if let editing = editingCellRef, editing != ref {
            commitInlineEdit(ref: editing)
        }
        selectedCell = ref
        formulaInput = activeSheet?.cells[ref]?.raw ?? ""
        livePreview = nil
    }

    private func beginInlineEdit(ref: String) {
        selectCell(ref)
        inlineInput = activeSheet?.cells[ref]?.raw ?? ""
        editingCellRef = ref
        inlineFieldFocused = true
    }

    private func switchToSheet(index: Int) {
        editingCellRef = nil
        activeSheetIndex = index
        selectedCell = "A1"
        formulaInput = activeSheet?.cells["A1"]?.raw ?? ""
        livePreview = nil
    }

    private func commitFormulaBar() {
        let value = formulaInput
        editingCellRef = nil
        Task { await commitCellValue(ref: selectedCell, raw: value, advanceDown: false) }
    }

    private func commitInlineEdit(ref: String) {
        let value = inlineInput
        editingCellRef = nil
        formulaInput = value
        Task { await commitCellValue(ref: ref, raw: value, advanceDown: true) }
    }

    private func scheduleLiveFormulaPreview(_ text: String) {
        previewTask?.cancel()
        let trimmed = text.trimmingCharacters(in: .whitespaces)
        guard trimmed.hasPrefix("="), let sheetName = activeSheet?.name else {
            livePreview = nil
            evaluatingPreview = false
            return
        }
        previewTask = Task {
            try? await Task.sleep(nanoseconds: 280_000_000)
            guard !Task.isCancelled, let client = context.store.client else { return }
            evaluatingPreview = true
            defer { evaluatingPreview = false }
            do {
                let result = try await client.send(
                    SheetsAPI.evaluateFormula(workbookId: workbookId, sheet: sheetName, formula: trimmed)
                )
                if !Task.isCancelled {
                    livePreview = result
                }
            } catch {
                // Keep quiet on transient preview errors while typing
            }
        }
    }

    // MARK: API Actions

    private func loadWorkbook() async {
        guard let client = context.store.client else {
            errorMessage = APIError.unauthorized.userMessage
            loading = false
            return
        }
        loading = true
        errorMessage = nil
        do {
            let loaded = try await client.send(SheetsAPI.getWorkbook(id: workbookId))
            detail = loaded
            if activeSheetIndex >= loaded.workbook.sheets.count {
                activeSheetIndex = 0
            }
            formulaInput = activeSheet?.cells[selectedCell]?.raw ?? ""
            livePreview = nil
            loading = false
        } catch is CancellationError {
            return
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            loading = false
        }
    }

    private func commitCellValue(ref: String, raw: String, advanceDown: Bool) async {
        guard let client = context.store.client,
              let sheet = activeSheet,
              let currentDetail = detail
        else { return }

        let existingRaw = sheet.cells[ref]?.raw ?? ""
        if existingRaw == raw {
            if advanceDown {
                let next = SheetsLogic.moveSelection(
                    from: ref, dx: 0, dy: 1, maxCols: gridSize.cols, maxRows: gridSize.rows
                )
                selectCell(next)
            }
            return
        }

        saving = true
        defer { saving = false }
        let op: SheetOp = raw.isEmpty
            ? .clearCell(sheet: sheet.name, cell: ref)
            : .setCell(sheet: sheet.name, cell: ref, raw: raw)

        do {
            let updated = try await client.send(
                SheetsAPI.mutateWorkbook(id: workbookId, baseVersion: currentDetail.workbook.version, ops: [op])
            )
            detail = updated
            livePreview = nil
            if advanceDown {
                let next = SheetsLogic.moveSelection(
                    from: ref, dx: 0, dy: 1, maxCols: gridSize.cols, maxRows: gridSize.rows
                )
                selectCell(next)
            } else {
                formulaInput = activeSheet?.cells[selectedCell]?.raw ?? ""
            }

            // Refresh charts live after cell edit
            if studioOpen && !charts.isEmpty {
                Task { await refreshAllEvaluatedCharts() }
            }

            // Automatic 2-way writeback to Knowledge frontmatter when editing a bound sheet row > 1
            if let binding = activeBaseBinding, binding.twoWay,
               let parsed = SheetsLogic.parseCellRef(ref), parsed.row > 1
            {
                Task {
                    await pushCellEditToKnowledge(binding: binding, ref: ref, raw: raw)
                }
            }
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "sheets.mutate.err",
                    title: "Couldn\u{2019}t save cell \(ref)",
                    description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                )
            )
        }
    }

    private func applyFormatKind(_ kind: String) {
        var next = selectedRawCell?.format ?? SheetCellFormat()
        next.kind = kind == "auto" ? nil : kind
        if kind == "currency" && (next.currency ?? "").isEmpty {
            next.currency = "USD"
        }
        Task { await applyCellFormat(next) }
    }

    private func toggleBoldFormat() {
        var next = selectedRawCell?.format ?? SheetCellFormat()
        next.bold.toggle()
        Task { await applyCellFormat(next) }
    }

    private func applyCellFormat(_ format: SheetCellFormat) async {
        guard let client = context.store.client,
              let sheet = activeSheet,
              let currentDetail = detail
        else { return }
        saving = true
        defer { saving = false }
        do {
            let updated = try await client.send(
                SheetsAPI.mutateWorkbook(
                    id: workbookId,
                    baseVersion: currentDetail.workbook.version,
                    ops: [.setFormat(sheet: sheet.name, cell: selectedCell, format: format)]
                )
            )
            detail = updated
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "sheets.fmt.err",
                    title: "Couldn\u{2019}t update format",
                    description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                )
            )
        }
    }

    private func addSheet(name: String) async {
        guard let client = context.store.client,
              let currentDetail = detail
        else { return }
        saving = true
        defer { saving = false }
        do {
            let updated = try await client.send(
                SheetsAPI.mutateWorkbook(
                    id: workbookId,
                    baseVersion: currentDetail.workbook.version,
                    ops: [.addSheet(name: name)]
                )
            )
            detail = updated
            activeSheetIndex = max(0, updated.workbook.sheets.count - 1)
            selectedCell = "A1"
            formulaInput = ""
            onRefreshWorkbooks()
            context.showToast(ToastItemModel(id: "sheets.add", title: "Added sheet \"\(name)\"", tone: .success))
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "sheets.add.err",
                    title: "Couldn\u{2019}t add sheet",
                    description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                )
            )
        }
    }

    private func importCSV(sheetName: String, csv: String) async {
        guard let client = context.store.client,
              let currentDetail = detail
        else { return }
        saving = true
        defer { saving = false }
        do {
            let updated = try await client.send(
                SheetsAPI.importCSV(
                    id: workbookId,
                    sheet: sheetName,
                    csv: csv,
                    baseVersion: currentDetail.workbook.version
                )
            )
            detail = updated
            if let idx = updated.workbook.sheets.firstIndex(where: { $0.name.caseInsensitiveCompare(sheetName) == .orderedSame }) {
                activeSheetIndex = idx
            }
            selectedCell = "A1"
            formulaInput = activeSheet?.cells["A1"]?.raw ?? ""
            onRefreshWorkbooks()
            context.showToast(ToastItemModel(id: "sheets.csv.in", title: "Imported CSV into \"\(sheetName)\"", tone: .success))
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "sheets.csv.in.err",
                    title: "CSV import failed",
                    description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                )
            )
        }
    }

    private func exportCurrentSheetCSV() async {
        guard let wb = detail?.workbook, let sheet = activeSheet else { return }

        let panel = NSSavePanel()
        panel.nameFieldStringValue = SheetsLogic.sanitizeExportFilename(wb.title, sheetName: sheet.name)
        panel.allowedContentTypes = [.commaSeparatedText]
        guard panel.runModal() == .OK, let destURL = panel.url else { return }

        do {
            let data: Data
            if let client = context.store.client,
               let serverData = try? await client.send(SheetsAPI.exportCSV(id: workbookId, sheet: sheet.name))
            {
                data = serverData
            } else if let evaluated = activeEvaluatedSheet {
                data = Data(SheetsLogic.formatCSV(from: evaluated).utf8)
            } else {
                data = Data()
            }
            try data.write(to: destURL, options: .atomic)
            context.showToast(
                ToastItemModel(id: "sheets.csv.out", title: "Exported \(destURL.lastPathComponent)", tone: .success)
            )
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "sheets.csv.out.err",
                    title: "CSV export failed",
                    description: error.localizedDescription,
                    tone: .error
                )
            )
        }
    }

    private func updateWorkbookMeta(title: String, description: String) async {
        guard let client = context.store.client else { return }
        saving = true
        defer { saving = false }
        do {
            let updated = try await client.send(
                SheetsAPI.updateWorkbookMeta(id: workbookId, title: title, description: description)
            )
            detail = updated
            onRefreshWorkbooks()
            context.showToast(ToastItemModel(id: "sheets.meta", title: "Workbook updated", tone: .success))
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "sheets.meta.err",
                    title: "Couldn\u{2019}t update workbook",
                    description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                )
            )
        }
    }

    private func applyProposal(_ proposal: SheetProposal) async {
        guard let client = context.store.client else { return }
        busyProposalId = proposal.id
        defer { busyProposalId = nil }
        do {
            let res = try await client.send(
                SheetsAPI.applyProposal(workbookId: workbookId, proposalId: proposal.id)
            )
            detail = res.workbook
            formulaInput = activeSheet?.cells[selectedCell]?.raw ?? ""
            expandedProposalIds.remove(proposal.id)
            onRefreshWorkbooks()
            context.showToast(
                ToastItemModel(id: "sheets.prop.apply.\(proposal.id)", title: "Applied proposal", tone: .success)
            )
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "sheets.prop.apply.err",
                    title: "Couldn\u{2019}t apply proposal",
                    description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                )
            )
        }
    }

    private func rejectProposal(_ proposal: SheetProposal) async {
        guard let client = context.store.client else { return }
        busyProposalId = proposal.id
        defer { busyProposalId = nil }
        do {
            _ = try await client.send(
                SheetsAPI.rejectProposal(workbookId: workbookId, proposalId: proposal.id)
            )
            detail?.proposals.removeAll { $0.id == proposal.id }
            expandedProposalIds.remove(proposal.id)
            context.showToast(
                ToastItemModel(id: "sheets.prop.reject.\(proposal.id)", title: "Proposal rejected", tone: .neutral)
            )
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "sheets.prop.reject.err",
                    title: "Couldn\u{2019}t reject proposal",
                    description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                )
            )
        }
    }

    private func deleteWorkbook() async {
        guard let client = context.store.client else { return }
        do {
            _ = try await client.send(SheetsAPI.deleteWorkbook(id: workbookId))
            onRefreshWorkbooks()
            context.showToast(ToastItemModel(id: "sheets.delete", title: "Workbook deleted", tone: .success))
            context.navigate("/sheets")
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "sheets.delete.err",
                    title: "Couldn\u{2019}t delete workbook",
                    description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                )
            )
        }
    }

    // MARK: Pillar 4 — Bidirectional Data Layer Actions

    private func loadDataLayer() async {
        guard let client = context.store.client else { return }
        let wbId = workbookId
        async let bindingsReq: SheetBaseBindingListResponse? = try? await client.send(SheetsDataAPI.listBindings(workbookId: wbId))
        async let feedsReq: SheetDataFeedListResponse? = try? await client.send(SheetsDataAPI.listFeeds(workbookId: wbId))
        async let chartsReq: SheetChartListResponse? = try? await client.send(SheetsDataAPI.listCharts(workbookId: wbId))

        let (bRes, fRes, cRes) = await (bindingsReq, feedsReq, chartsReq)
        if let bRes { bindings = bRes.bindings }
        if let fRes { feeds = fRes.feeds }
        if let cRes { charts = cRes.charts }
        if studioOpen && studioTab == .charts {
            await refreshAllEvaluatedCharts()
        }
    }

    private func syncActiveBaseBinding(_ binding: SheetBaseBinding) async {
        guard let client = context.store.client else { return }
        syncingBinding = true
        defer { syncingBinding = false }
        do {
            let res = try await client.send(
                SheetsDataAPI.syncBinding(workbookId: workbookId, bindingId: binding.id)
            )
            detail = res.workbook
            if let idx = bindings.firstIndex(where: { $0.id == res.binding.id }) {
                bindings[idx] = res.binding
            }
            formulaInput = activeSheet?.cells[selectedCell]?.raw ?? ""
            if studioOpen && !charts.isEmpty {
                await refreshAllEvaluatedCharts()
            }
            context.showToast(ToastItemModel(
                id: "sheets.base.sync.\(binding.id)",
                title: "Synced \"\(res.binding.baseName)\"",
                description: "\(res.rowsSynced) rows refreshed",
                tone: .success
            ))
        } catch {
            context.showToast(ToastItemModel(
                id: "sheets.base.sync.err",
                title: "Base sync failed",
                description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                tone: .error
            ))
        }
    }

    private func pushCellEditToKnowledge(binding: SheetBaseBinding, ref: String, raw: String) async {
        guard let client = context.store.client else { return }
        // Ignore formula cells so we only push literal property values back to frontmatter.
        if raw.trimmingCharacters(in: .whitespaces).hasPrefix("=") {
            return
        }
        let value: JSONValue? = raw.isEmpty ? nil : .string(raw)
        let edit = SheetBasePushEdit(cell: ref, value: value)
        do {
            let res = try await client.send(
                SheetsDataAPI.pushBaseEdits(
                    workbookId: workbookId,
                    bindingId: binding.id,
                    sheetName: binding.sheetName,
                    edits: [edit]
                )
            )
            if res.paused > 0 || res.suggested > 0 {
                let firstReason = res.results.first(where: { $0.status == "paused" || $0.status == "suggested" })?.reason
                context.showToast(ToastItemModel(
                    id: "sheets.base.push.review.\(ref)",
                    title: res.paused > 0 ? "Knowledge page is paused" : "Page requires review",
                    description: firstReason ?? "Edit saved in sheet; Knowledge page frontmatter was not modified.",
                    tone: .neutral
                ))
            } else if res.applied > 0, let outcome = res.results.first {
                let prop = outcome.property ?? ref
                context.showToast(ToastItemModel(
                    id: "sheets.base.push.ok.\(ref)",
                    title: "Synced \(prop) to Knowledge",
                    description: outcome.pagePath,
                    tone: .success
                ))
            }
        } catch {
            // Silently ignore read-only column refusals; surface unexpected API failures.
            if let apiErr = error as? APIError {
                context.showToast(ToastItemModel(
                    id: "sheets.base.push.err.\(ref)",
                    title: "Two-way sync notice",
                    description: apiErr.userMessage,
                    tone: .neutral
                ))
            }
        }
    }

    private func refreshAllEvaluatedCharts() async {
        guard context.store.client != nil else { return }
        for chart in charts {
            await refreshEvaluatedChart(chartId: chart.id)
        }
    }

    private func refreshEvaluatedChart(chartId: String) async {
        guard let client = context.store.client else { return }
        if let evaluated = try? await client.send(
            SheetsDataAPI.evaluateChart(workbookId: workbookId, chartId: chartId)
        ) {
            evaluatedCharts[chartId] = evaluated
        }
    }

    private func deleteChart(_ chart: SheetChartRecord) async {
        guard let client = context.store.client else { return }
        do {
            _ = try await client.send(SheetsDataAPI.deleteChart(workbookId: workbookId, chartId: chart.id))
            charts.removeAll { $0.id == chart.id }
            evaluatedCharts.removeValue(forKey: chart.id)
            context.showToast(ToastItemModel(
                id: "sheets.chart.del.\(chart.id)",
                title: "Deleted chart \"\(chart.title)\"",
                tone: .neutral
            ))
        } catch {
            context.showToast(ToastItemModel(
                id: "sheets.chart.del.err",
                title: "Couldn\u{2019}t delete chart",
                description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                tone: .error
            ))
        }
    }
}

// MARK: - Modal Sheets

private struct NewWorkbookSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let onCreated: (SheetWorkbookDetail) -> Void

    @State private var title = ""
    @State private var description = ""
    @State private var saving = false
    @State private var errorMessage: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("New Workbook")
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
                Text("Title")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextField("Q4 Financial Model", text: $title)
                    .textFieldStyle(.roundedBorder)
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Description (optional)")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextField("Revenue assumptions and scenario analysis", text: $description)
                    .textFieldStyle(.roundedBorder)
            }

            HStack {
                Spacer()
                Button("Create Workbook") {
                    createWorkbook()
                }
                .buttonStyle(.vesper(.primary))
                .disabled(saving || title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                .keyboardShortcut(.defaultAction)
            }
        }
        .padding(20)
        .frame(width: 440)
        .background(theme.palette.surface)
    }

    private func createWorkbook() {
        guard let client = context.store.client else {
            errorMessage = APIError.unauthorized.userMessage
            return
        }
        saving = true
        errorMessage = nil
        let cleanTitle = title.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanDesc = description.trimmingCharacters(in: .whitespacesAndNewlines)

        Task {
            defer { saving = false }
            do {
                let created = try await client.send(
                    SheetsAPI.createWorkbook(title: cleanTitle, description: cleanDesc)
                )
                onCreated(created)
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

private struct ImportCSVSheet: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let defaultSheetName: String
    let onImport: (String, String) -> Void

    @State private var sheetName = ""
    @State private var csvText = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("Import CSV")
                    .vesperText(.heading, theme)
                Spacer()
                Button("Choose File\u{2026}") {
                    pickCSVFile()
                }
                .buttonStyle(.vesper())
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper())
                    .keyboardShortcut(.cancelAction)
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Target Sheet Name")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextField("Imported", text: $sheetName)
                    .textFieldStyle(.roundedBorder)
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("CSV Data")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextEditor(text: $csvText)
                    .font(.system(size: theme.pointSize(.small), design: .monospaced))
                    .frame(height: 180)
                    .scrollContentBackground(.hidden)
                    .padding(6)
                    .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
            }

            HStack {
                Spacer()
                Button("Import") {
                    let target = sheetName.trimmingCharacters(in: .whitespacesAndNewlines)
                    onImport(target.isEmpty ? "Imported" : target, csvText)
                }
                .buttonStyle(.vesper(.primary))
                .disabled(csvText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(20)
        .frame(width: 520)
        .background(theme.palette.surface)
        .onAppear {
            if sheetName.isEmpty {
                sheetName = defaultSheetName
            }
        }
    }

    private func pickCSVFile() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.commaSeparatedText, .plainText]
        panel.allowsMultipleSelection = false
        guard panel.runModal() == .OK, let url = panel.url else { return }
        if let content = try? String(contentsOf: url, encoding: .utf8) {
            csvText = content
            let stem = url.deletingPathExtension().lastPathComponent
            if !stem.isEmpty {
                sheetName = stem
            }
        }
    }
}

private struct AddSheetModal: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let existingNames: [String]
    let onAdd: (String) -> Void

    @State private var name = ""

    private var trimmedName: String {
        name.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var isDuplicate: Bool {
        existingNames.contains { $0.caseInsensitiveCompare(trimmedName) == .orderedSame }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("Add Sheet")
                    .vesperText(.heading, theme)
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper())
                    .keyboardShortcut(.cancelAction)
            }

            TextField("Sheet name", text: $name)
                .textFieldStyle(.roundedBorder)

            if isDuplicate {
                Text("A sheet named \"\(trimmedName)\" already exists.")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack {
                Spacer()
                Button("Add Sheet") {
                    onAdd(trimmedName)
                }
                .buttonStyle(.vesper(.primary))
                .disabled(trimmedName.isEmpty || isDuplicate)
                .keyboardShortcut(.defaultAction)
            }
        }
        .padding(20)
        .frame(width: 360)
        .background(theme.palette.surface)
        .onAppear {
            if name.isEmpty {
                name = "Sheet\(existingNames.count + 1)"
            }
        }
    }
}

private struct RenameWorkbookModal: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let initialTitle: String
    let initialDescription: String
    let onSave: (String, String) -> Void

    @State private var title = ""
    @State private var description = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("Workbook Details")
                    .vesperText(.heading, theme)
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper())
                    .keyboardShortcut(.cancelAction)
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Title")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextField("Title", text: $title)
                    .textFieldStyle(.roundedBorder)
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Description")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextField("Description", text: $description)
                    .textFieldStyle(.roundedBorder)
            }

            HStack {
                Spacer()
                Button("Save") {
                    onSave(
                        title.trimmingCharacters(in: .whitespacesAndNewlines),
                        description.trimmingCharacters(in: .whitespacesAndNewlines)
                    )
                }
                .buttonStyle(.vesper(.primary))
                .disabled(title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                .keyboardShortcut(.defaultAction)
            }
        }
        .padding(20)
        .frame(width: 420)
        .background(theme.palette.surface)
        .onAppear {
            title = initialTitle
            description = initialDescription
        }
    }
}
