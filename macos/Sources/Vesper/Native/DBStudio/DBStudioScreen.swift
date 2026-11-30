import AppKit
import SwiftUI
import VesperCore

/// `/db-studio`: Native macOS Database Studio workbench for Vesper's built-in read-only Postgres,
/// auto-discovered Custom App SQLite databases, and user-saved encrypted Postgres/SQLite connections.
struct DBStudioScreen: View {
    typealias StudioTab = DBStudioNav.StudioTab

    enum TableSubTab: String, CaseIterable, Identifiable {
        case rows = "Rows"
        case columns = "Columns"
        case indexes = "Indexes"
        case foreignKeys = "Foreign Keys"
        case ddl = "DDL"

        var id: String { rawValue }
    }

    private struct SelectedCellDetail: Identifiable {
        let id = UUID()
        let column: String
        let columnType: String
        let rowIndex: Int
        let value: AnyJSONValue
    }

    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    // Connections & Schema
    @State private var connections: [DBConnection] = []
    @State private var selectedConnectionId: String?
    @State private var loadingConnections = true
    @State private var connectionsError: String?

    @State private var schemaGraph: DBSchemaGraph?
    @State private var loadingSchema = false
    @State private var schemaError: String?

    // Saved Queries
    @State private var savedQueries: [DBSavedQuery] = []
    @State private var selectedQueryId: String?

    // Navigation & Tabs
    @State private var activeTab: StudioTab = .sql
    @State private var searchQuery = ""
    @State private var selectedTableId: String?

    // SQL Editor & Results
    @State private var sqlText = "SELECT table_name, table_type\nFROM information_schema.tables\nWHERE table_schema = 'public'\nORDER BY table_name\nLIMIT 50;"
    @State private var readOnlyMode = true
    @State private var runningQuery = false
    @State private var queryResult: DBQueryResult?
    @State private var queryError: String?
    @State private var resultSortColumnIndex: Int?
    @State private var resultSortAscending = true
    @State private var selectedCell: SelectedCellDetail?
    @State private var exportingSheet = false

    // EXPLAIN
    @State private var explainAnalyze = true
    @State private var runningExplain = false
    @State private var explainPlan: DBExplainPlan?
    @State private var explainError: String?

    // Table Browser
    @State private var tableSubTab: TableSubTab = .rows
    @State private var browseResult: DBQueryResult?
    @State private var loadingBrowse = false
    @State private var browseError: String?
    @State private var browseOffset = 0
    @State private var browseSortCol: String?
    @State private var browseSortDir: String = "asc"
    private let browsePageSize = 100

    // Ask Persona
    @State private var askingPersona = false

    // Sheets & Confirmations
    @State private var addConnectionSheetOpen = false
    @State private var saveQuerySheetOpen = false
    @State private var connectionPendingDelete: DBConnection?
    @State private var queryPendingDelete: DBSavedQuery?

    private var selectedConnection: DBConnection? {
        guard let selectedConnectionId else { return nil }
        return connections.first { $0.id == selectedConnectionId }
    }

    private var tables: [DBTableSchema] {
        schemaGraph?.tables ?? []
    }

    private var selectedTable: DBTableSchema? {
        guard let selectedTableId else { return nil }
        return tables.first { $0.qualifiedName == selectedTableId }
    }

    private var effectiveReadOnly: Bool {
        if let conn = selectedConnection, conn.readOnlyForced { return true }
        return readOnlyMode
    }

    private var currentChrome: NativeChrome {
        let canRun = selectedConnection != nil && !sqlText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && !runningQuery
        let items: [ShellToolbarItem] = [
            ShellToolbarItem(id: "db_studio.refresh", label: "Refresh", icon: "refresh", kind: .button, accent: false, showsLabel: false),
            ShellToolbarItem(id: "db_studio.run", label: "Run", icon: "play", kind: .button, disabled: !canRun, accent: true, showsLabel: true),
            ShellToolbarItem(id: "db_studio.explain", label: "Explain", icon: "bolt", kind: .button, disabled: !canRun || runningExplain, accent: false, showsLabel: true),
            ShellToolbarItem(id: "db_studio.ask_persona", label: "Ask Persona", icon: "sparkles", kind: .button, disabled: selectedConnection == nil || askingPersona, accent: false, showsLabel: true),
            ShellToolbarItem(id: "db_studio.add_connection", label: "Add Connection", icon: "plus", kind: .button, accent: false, showsLabel: true),
        ]
        let subtitle: String = {
            guard let conn = selectedConnection else { return "PostgreSQL & SQLite Workbench" }
            let mode = effectiveReadOnly ? "Read-Only" : "Read-Write"
            return "\(conn.name) · \(conn.driver.uppercased()) · \(mode)"
        }()
        return NativeChrome(
            title: "Database Studio",
            subtitle: subtitle,
            toolbarItems: items,
            navigator: DBStudioNav.navModel(
                connections: connections,
                selectedConnectionId: selectedConnectionId,
                tables: tables,
                selectedTableId: selectedTableId,
                savedQueries: savedQueries,
                selectedQueryId: selectedQueryId,
                activeTab: activeTab,
                search: searchQuery,
                loadingConnections: loadingConnections,
                loadingSchema: loadingSchema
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
                await loadConnections(selectDefaultIfNeeded: true)
            }
            .task(id: selectedConnectionId) {
                guard let conn = selectedConnection else {
                    schemaGraph = nil
                    savedQueries = []
                    return
                }
                readOnlyMode = conn.readOnlyForced || conn.readOnlyDefault
                selectedTableId = nil
                selectedQueryId = nil
                browseResult = nil
                browseOffset = 0
                browseSortCol = nil
                if conn.isSQLite && sqlText.contains("information_schema.tables") {
                    sqlText = "SELECT name, type\nFROM sqlite_master\nWHERE type IN ('table', 'view')\nORDER BY name;"
                } else if conn.isPostgres && sqlText.contains("sqlite_master") {
                    sqlText = "SELECT table_name, table_type\nFROM information_schema.tables\nWHERE table_schema = 'public'\nORDER BY table_name\nLIMIT 50;"
                }
                async let schemaTask: Void = loadSchema(connectionId: conn.id)
                async let queriesTask: Void = loadSavedQueries(connectionKey: conn.id)
                _ = await (schemaTask, queriesTask)
            }
            .task(id: "\(selectedConnectionId ?? "")|\(selectedTableId ?? "")|\(browseOffset)|\(browseSortCol ?? "")|\(browseSortDir)|\(activeTab.rawValue)|\(tableSubTab.rawValue)") {
                guard activeTab == .browse, tableSubTab == .rows else { return }
                await loadBrowseRows()
            }
            .sheet(isPresented: $addConnectionSheetOpen) {
                AddDBConnectionSheet { created in
                    connections.append(created)
                    selectedConnectionId = created.id
                }
                .environment(context)
                .environment(\.vesperTheme, theme)
            }
            .sheet(isPresented: $saveQuerySheetOpen) {
                if let conn = selectedConnection {
                    SaveDBQuerySheet(
                        connectionKey: conn.id,
                        sqlText: sqlText,
                        lastRunMs: queryResult.map { Int($0.durationMs) },
                        lastRowCount: queryResult?.rowCount
                    ) { saved in
                        savedQueries.removeAll { $0.id == saved.id }
                        savedQueries.insert(saved, at: 0)
                        selectedQueryId = saved.id
                    }
                    .environment(context)
                    .environment(\.vesperTheme, theme)
                }
            }
            .popover(item: $selectedCell) { cell in
                cellDetailPopover(cell)
            }
            .alert(
                "Delete Connection?",
                isPresented: Binding(
                    get: { connectionPendingDelete != nil },
                    set: { if !$0 { connectionPendingDelete = nil } }
                ),
                presenting: connectionPendingDelete
            ) { target in
                Button("Delete", role: .destructive) {
                    Task { await deleteConnection(target) }
                }
                Button("Cancel", role: .cancel) {
                    connectionPendingDelete = nil
                }
            } message: { target in
                Text("Remove saved connection \"\(target.name)\"? The underlying database will not be affected.")
            }
            .alert(
                "Delete Saved Query?",
                isPresented: Binding(
                    get: { queryPendingDelete != nil },
                    set: { if !$0 { queryPendingDelete = nil } }
                ),
                presenting: queryPendingDelete
            ) { target in
                Button("Delete", role: .destructive) {
                    Task { await deleteSavedQuery(target) }
                }
                Button("Cancel", role: .cancel) {
                    queryPendingDelete = nil
                }
            } message: { target in
                Text("Delete saved query \"\(target.title)\"? This cannot be undone.")
            }
    }

    // MARK: - Command Handling

    private func handleCommand(_ command: NativeCommand) {
        if case .toolbarAction(let itemId, _) = command {
            switch itemId {
            case "db_studio.refresh":
                Task { await refreshAll() }
            case "db_studio.run":
                Task { await executeCurrentSQL() }
            case "db_studio.explain":
                Task { await executeExplain() }
            case "db_studio.ask_persona":
                Task { await askPersonaWithSchemaContext() }
            case "db_studio.add_connection":
                addConnectionSheetOpen = true
            default:
                break
            }
            return
        }

        guard let action = DBStudioNav.action(for: command) else { return }
        switch action {
        case .refresh:
            Task { await refreshAll() }
        case .addConnection:
            addConnectionSheetOpen = true
        case .search(let q):
            searchQuery = q
        case .selectTab(let tab):
            activeTab = tab
        case .selectConnection(let id):
            selectedConnectionId = id
        case .testConnection(let id):
            Task { await testConnection(id: id) }
        case .deleteConnection(let id):
            connectionPendingDelete = connections.first { $0.id == id && $0.isSaved }
        case .selectTable(let qualifiedName):
            selectedTableId = qualifiedName
            browseOffset = 0
            browseSortCol = nil
            if activeTab != .erd {
                activeTab = .browse
                tableSubTab = .rows
            }
        case .browseTable(let qualifiedName):
            selectedTableId = qualifiedName
            browseOffset = 0
            browseSortCol = nil
            activeTab = .browse
            tableSubTab = .rows
        case .generateSelect(let qualifiedName):
            if let table = tables.first(where: { $0.qualifiedName == qualifiedName }) {
                let driver = selectedConnection?.driver ?? "postgres"
                sqlText = DBStudioLogic.generateSelectSQL(table: table, driver: driver)
                selectedTableId = qualifiedName
                activeTab = .sql
            }
        case .copyDDL(let qualifiedName):
            if let table = tables.first(where: { $0.qualifiedName == qualifiedName }) {
                copyTableDDL(table)
            }
        case .selectSavedQuery(let id):
            if let query = savedQueries.first(where: { $0.id == id }) {
                selectedQueryId = query.id
                sqlText = query.sqlText
                activeTab = .sql
            }
        case .deleteSavedQuery(let id):
            queryPendingDelete = savedQueries.first { $0.id == id }
        }
    }

    // MARK: - Main Content

    @ViewBuilder
    private var mainContent: some View {
        if let connectionsError, connections.isEmpty {
            QueryErrorView(message: connectionsError) {
                Task { await loadConnections(selectDefaultIfNeeded: true) }
            }
        } else if loadingConnections && connections.isEmpty {
            VStack(spacing: 12) {
                SkeletonBar(height: 24)
                SkeletonBar(height: 160)
                SkeletonBar(height: 220)
            }
            .padding(24)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        } else if selectedConnection == nil {
            emptyConnectionState
        } else {
            switch activeTab {
            case .sql:
                sqlEditorAndResultsTab
            case .erd:
                erdTab
            case .explain:
                explainTab
            case .browse:
                tableBrowserTab
            }
        }
    }

    private var emptyConnectionState: some View {
        VStack(spacing: 12) {
            Image(systemName: "cylinder.split.1x2")
                .font(.system(size: 32))
                .foregroundStyle(theme.palette.tertiaryText)
            Text("No Database Selected")
                .vesperText(.heading, theme)
                .foregroundStyle(theme.palette.text)
            Text("Pick a connection from the sidebar or add a new PostgreSQL / SQLite connection.")
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.secondaryText)
            Button("Add Connection") {
                addConnectionSheetOpen = true
            }
            .buttonStyle(.vesper(.primary))
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    // MARK: - Tab 1: SQL Editor & Results Grid

    private var sqlEditorAndResultsTab: some View {
        VSplitView {
            // Top Split: SQL Editor + Compact Execution Toolbar
            VStack(spacing: 0) {
                sqlExecutionToolbar
                Divider().overlay(theme.palette.border)

                TextEditor(text: $sqlText)
                    .font(.system(size: theme.contentPointSize(.body), design: .monospaced))
                    .foregroundStyle(theme.palette.text)
                    .scrollContentBackground(.hidden)
                    .padding(10)
                    .background(theme.palette.background)
                    .frame(minHeight: 150, maxHeight: .infinity)
            }
            .frame(minHeight: 190)

            // Bottom Split: Results Bar + Tabular Grid
            VStack(spacing: 0) {
                resultsToolbar
                Divider().overlay(theme.palette.border)

                if runningQuery {
                    VStack(spacing: 10) {
                        ProgressView()
                            .controlSize(.small)
                        Text("Executing query\u{2026}")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else if let queryError {
                    sqlErrorBanner(queryError)
                } else if let result = queryResult {
                    if result.columns.isEmpty {
                        nonTabularResultBanner(result)
                    } else {
                        let sortedRows: [[AnyJSONValue]] = {
                            if let colIdx = resultSortColumnIndex {
                                return DBStudioLogic.sortRows(result.rows, columnIndex: colIdx, ascending: resultSortAscending)
                            }
                            return result.rows
                        }()
                        tabularResultsGrid(
                            columns: result.columns,
                            columnTypes: result.columnTypes,
                            rows: sortedRows,
                            sortColumnIndex: resultSortColumnIndex,
                            sortAscending: resultSortAscending,
                            onHeaderClick: { idx in
                                if resultSortColumnIndex == idx {
                                    resultSortAscending.toggle()
                                } else {
                                    resultSortColumnIndex = idx
                                    resultSortAscending = true
                                }
                            }
                        )
                    }
                } else {
                    VStack(spacing: 8) {
                        Text("Write SQL above and press \u{2318}\u{21A9} to run")
                            .vesperText(.body, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        HStack(spacing: 12) {
                            HStack(spacing: 4) {
                                KeyCap(key: "\u{2318}")
                                KeyCap(key: "\u{21A9}")
                                Text("Run")
                                    .vesperText(.small, theme)
                                    .foregroundStyle(theme.palette.tertiaryText)
                            }
                            HStack(spacing: 4) {
                                KeyCap(key: "\u{21E7}")
                                KeyCap(key: "\u{2318}")
                                KeyCap(key: "\u{21A9}")
                                Text("Explain")
                                    .vesperText(.small, theme)
                                    .foregroundStyle(theme.palette.tertiaryText)
                            }
                        }
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
            .frame(minHeight: 180)
        }
    }

    private var sqlExecutionToolbar: some View {
        HStack(spacing: 8) {
            if let conn = selectedConnection {
                if conn.readOnlyForced {
                    HStack(spacing: 4) {
                        Image(systemName: "lock.fill")
                            .font(.system(size: 10))
                        Text("Read-Only Locked")
                            .vesperText(.small, theme)
                    }
                    .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(
                        theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.14)),
                        in: RoundedRectangle(cornerRadius: 6)
                    )
                    .help("This connection is permanently locked to read-only transactions.")
                } else {
                    Toggle(isOn: $readOnlyMode) {
                        HStack(spacing: 4) {
                            Image(systemName: readOnlyMode ? "lock.fill" : "lock.open.fill")
                                .font(.system(size: 10))
                            Text(readOnlyMode ? "Read-Only" : "Write Enabled")
                                .vesperText(.small, theme)
                        }
                        .foregroundStyle(readOnlyMode ? theme.palette.secondaryText : theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    }
                    .toggleStyle(.button)
                    .controlSize(.small)
                }
            }

            Spacer()

            Button {
                saveQuerySheetOpen = true
            } label: {
                Label("Save Query", systemImage: "bookmark")
            }
            .buttonStyle(.vesper(.outline))
            .disabled(sqlText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)

            Button {
                Task { await askPersonaWithSchemaContext() }
            } label: {
                Label(askingPersona ? "Opening\u{2026}" : "Ask Persona", systemImage: "sparkles")
            }
            .buttonStyle(.vesper(.outline))
            .disabled(askingPersona)

            Button {
                Task { await executeExplain() }
            } label: {
                Label("Explain", systemImage: "bolt")
            }
            .buttonStyle(.vesper(.outline))
            .keyboardShortcut(.return, modifiers: [.command, .shift])
            .disabled(runningExplain || sqlText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)

            Button {
                Task { await executeCurrentSQL() }
            } label: {
                Label(runningQuery ? "Running\u{2026}" : "Run", systemImage: "play.fill")
            }
            .buttonStyle(.vesper(.primary))
            .keyboardShortcut(.return, modifiers: .command)
            .disabled(runningQuery || sqlText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(theme.palette.surface.opacity(0.7))
    }

    private var resultsToolbar: some View {
        HStack(spacing: 10) {
            if let result = queryResult {
                TonePill(label: DBStudioLogic.formatDuration(ms: result.durationMs), tone: "done")
                if !result.columns.isEmpty {
                    TonePill(label: "\(result.rowCount) row\(result.rowCount == 1 ? "" : "s")", tone: "neutral")
                } else {
                    TonePill(label: "\(result.rowsAffected) affected", tone: "neutral")
                }
                if result.truncated {
                    TonePill(label: "Truncated", tone: "human")
                }
            } else {
                Text("Results")
                    .vesperText(.small, theme)
                    .fontWeight(.semibold)
                    .foregroundStyle(theme.palette.secondaryText)
            }

            Spacer()

            if let result = queryResult, !result.columns.isEmpty {
                Button("Copy CSV") {
                    let csv = DBStudioLogic.formatCSV(columns: result.columns, rows: result.rows)
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(csv, forType: .string)
                    showToast(id: "db.copy.csv", title: "Copied CSV", description: "\(result.rowCount) rows copied to clipboard.", tone: .success)
                }
                .buttonStyle(.vesper(.outline))

                Button("Copy JSON") {
                    let json = DBStudioLogic.formatJSON(columns: result.columns, rows: result.rows)
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(json, forType: .string)
                    showToast(id: "db.copy.json", title: "Copied JSON", description: "\(result.rowCount) rows copied to clipboard.", tone: .success)
                }
                .buttonStyle(.vesper(.outline))

                Button {
                    Task { await exportResultsToSheet(result) }
                } label: {
                    Label(exportingSheet ? "Exporting\u{2026}" : "Export to Sheet", systemImage: "tablecells.badge.ellipsis")
                }
                .buttonStyle(.vesper(.primary))
                .disabled(exportingSheet)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 7)
        .background(theme.palette.surface.opacity(0.6))
    }

    private func sqlErrorBanner(_ message: String) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Image(systemName: "exclamationmark.octagon.fill")
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                Text("Query Error")
                    .vesperText(.heading, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                Spacer()
                Button {
                    Task { await askPersonaWithSchemaContext() }
                } label: {
                    Label("Ask Persona to Fix", systemImage: "sparkles")
                }
                .buttonStyle(.vesper(.outline))
            }
            Text(message)
                .font(.system(size: 12, design: .monospaced))
                .foregroundStyle(theme.palette.text)
                .textSelection(.enabled)
        }
        .padding(16)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.08)))
    }

    private func nonTabularResultBanner(_ result: DBQueryResult) -> some View {
        VStack(spacing: 8) {
            Image(systemName: "checkmark.circle.fill")
                .font(.system(size: 24))
                .foregroundStyle(theme.swiftUIColor("pill-done-fg", fallback: .green))
            Text("Statement executed in \(DBStudioLogic.formatDuration(ms: result.durationMs))")
                .vesperText(.heading, theme)
                .foregroundStyle(theme.palette.text)
            Text("\(result.rowsAffected) row\(result.rowsAffected == 1 ? "" : "s") affected.")
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.secondaryText)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    // MARK: - Shared Tabular Results Grid

    private func tabularResultsGrid(
        columns: [String],
        columnTypes: [String],
        rows: [[AnyJSONValue]],
        sortColumnIndex: Int?,
        sortAscending: Bool,
        onHeaderClick: @escaping (Int) -> Void
    ) -> some View {
        let colWidth: CGFloat = 164
        let rowNumWidth: CGFloat = 46

        return ScrollView([.horizontal, .vertical]) {
            LazyVStack(alignment: .leading, spacing: 0, pinnedViews: [.sectionHeaders]) {
                Section {
                    ForEach(Array(rows.enumerated()), id: \.offset) { rowIdx, row in
                        HStack(spacing: 0) {
                            Text("\(rowIdx + 1)")
                                .font(.system(size: 10, design: .monospaced))
                                .foregroundStyle(theme.palette.tertiaryText)
                                .frame(width: rowNumWidth, alignment: .trailing)
                                .padding(.trailing, 8)
                                .padding(.vertical, 6)

                            ForEach(0..<columns.count, id: \.self) { colIdx in
                                let value = colIdx < row.count ? row[colIdx] : .null
                                let colType = colIdx < columnTypes.count ? columnTypes[colIdx] : ""
                                Button {
                                    selectedCell = SelectedCellDetail(
                                        column: columns[colIdx],
                                        columnType: colType,
                                        rowIndex: rowIdx + 1,
                                        value: value
                                    )
                                } label: {
                                    cellView(value)
                                        .frame(width: colWidth, alignment: value.isNumeric ? .trailing : .leading)
                                        .padding(.horizontal, 8)
                                        .padding(.vertical, 6)
                                        .contentShape(Rectangle())
                                }
                                .buttonStyle(.plain)
                                .overlay(alignment: .trailing) {
                                    Rectangle()
                                        .fill(theme.palette.rowBorder.opacity(0.5))
                                        .frame(width: 1)
                                }
                            }
                        }
                        .background(rowIdx % 2 == 1 ? theme.palette.surface.opacity(0.45) : Color.clear)
                        .overlay(alignment: .bottom) {
                            Rectangle()
                                .fill(theme.palette.rowBorder.opacity(0.6))
                                .frame(height: 1)
                        }
                    }
                } header: {
                    HStack(spacing: 0) {
                        Text("#")
                            .font(.system(size: 10, weight: .semibold, design: .monospaced))
                            .foregroundStyle(theme.palette.tertiaryText)
                            .frame(width: rowNumWidth, alignment: .trailing)
                            .padding(.trailing, 8)
                            .padding(.vertical, 7)

                        ForEach(Array(columns.enumerated()), id: \.offset) { idx, col in
                            let isSorted = sortColumnIndex == idx
                            let colType = idx < columnTypes.count ? columnTypes[idx] : ""
                            Button {
                                onHeaderClick(idx)
                            } label: {
                                HStack(spacing: 4) {
                                    VStack(alignment: .leading, spacing: 1) {
                                        Text(col)
                                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                            .foregroundStyle(theme.palette.text)
                                            .lineLimit(1)
                                        if !colType.isEmpty {
                                            Text(colType)
                                                .font(.system(size: 9, design: .monospaced))
                                                .foregroundStyle(theme.palette.tertiaryText)
                                                .lineLimit(1)
                                        }
                                    }
                                    Spacer(minLength: 2)
                                    if isSorted {
                                        Image(systemName: sortAscending ? "chevron.up" : "chevron.down")
                                            .font(.system(size: 9, weight: .bold))
                                            .foregroundStyle(theme.palette.accent)
                                    }
                                }
                                .frame(width: colWidth, alignment: .leading)
                                .padding(.horizontal, 8)
                                .padding(.vertical, 6)
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            .overlay(alignment: .trailing) {
                                Rectangle()
                                    .fill(theme.palette.border.opacity(0.7))
                                    .frame(width: 1)
                            }
                        }
                    }
                    .background(theme.palette.surface)
                    .overlay(alignment: .bottom) {
                        Rectangle()
                            .fill(theme.palette.border)
                            .frame(height: 1)
                    }
                }
            }
        }
        .background(theme.palette.background)
    }

    @ViewBuilder
    private func cellView(_ value: AnyJSONValue) -> some View {
        if value.isNull {
            Text("NULL")
                .font(.system(size: 10, weight: .medium, design: .monospaced))
                .foregroundStyle(theme.palette.tertiaryText)
                .padding(.horizontal, 5)
                .padding(.vertical, 1)
                .background(theme.palette.border.opacity(0.28), in: RoundedRectangle(cornerRadius: 3))
        } else {
            Text(value.displayString)
                .font(.system(size: theme.pointSize(.small), design: value.isNumeric ? .monospaced : .default))
                .foregroundStyle(theme.palette.text)
                .lineLimit(1)
                .truncationMode(.tail)
        }
    }

    private func cellDetailPopover(_ cell: SelectedCellDetail) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text(cell.column)
                        .vesperText(.heading, theme)
                        .foregroundStyle(theme.palette.text)
                    Text("Row #\(cell.rowIndex)\(cell.columnType.isEmpty ? "" : " · \(cell.columnType)")")
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(theme.palette.tertiaryText)
                }
                Spacer()
                Button("Copy") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(cell.value.displayString, forType: .string)
                    selectedCell = nil
                }
                .buttonStyle(.vesper(.outline))
            }
            Divider().overlay(theme.palette.border)
            ScrollView {
                Text(cell.value.displayString)
                    .font(.system(size: 12, design: .monospaced))
                    .foregroundStyle(cell.value.isNull ? theme.palette.tertiaryText : theme.palette.text)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: 240)
        }
        .padding(14)
        .frame(width: 360)
        .background(theme.palette.surface)
    }

    // MARK: - Tab 2: Schema ERD

    @ViewBuilder
    private var erdTab: some View {
        if loadingSchema && schemaGraph == nil {
            VStack(spacing: 10) {
                ProgressView().controlSize(.small)
                Text("Introspecting schema\u{2026}")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if let schemaError, schemaGraph == nil {
            QueryErrorView(message: schemaError) {
                if let id = selectedConnectionId {
                    Task { await loadSchema(connectionId: id) }
                }
            }
        } else if let graph = schemaGraph {
            DBStudioERDView(
                schema: graph,
                selectedTableId: $selectedTableId,
                onBrowseTable: { table in
                    selectedTableId = table.qualifiedName
                    browseOffset = 0
                    browseSortCol = nil
                    activeTab = .browse
                    tableSubTab = .rows
                },
                onGenerateSelect: { table in
                    let driver = selectedConnection?.driver ?? graph.driver
                    sqlText = DBStudioLogic.generateSelectSQL(table: table, driver: driver)
                    activeTab = .sql
                },
                onCopyDDL: { table in
                    copyTableDDL(table)
                }
            )
        } else {
            Text("Select a connection to inspect its schema.")
                .vesperText(.body, theme)
                .foregroundStyle(theme.palette.secondaryText)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    // MARK: - Tab 3: EXPLAIN ANALYZE

    private var explainTab: some View {
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                Picker("Mode", selection: $explainAnalyze) {
                    Text("EXPLAIN ANALYZE").tag(true)
                    Text("Estimate Only").tag(false)
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .frame(width: 260)

                Text(sqlText.replacingOccurrences(of: "\n", with: " "))
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(theme.palette.secondaryText)
                    .lineLimit(1)
                    .truncationMode(.tail)

                Spacer()

                Button {
                    Task { await executeExplain() }
                } label: {
                    Label(runningExplain ? "Analyzing\u{2026}" : "Run EXPLAIN", systemImage: "bolt.fill")
                }
                .buttonStyle(.vesper(.primary))
                .disabled(runningExplain || sqlText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 9)
            .background(theme.palette.surface.opacity(0.6))

            Divider().overlay(theme.palette.border)

            if runningExplain {
                VStack(spacing: 10) {
                    ProgressView().controlSize(.small)
                    Text("Running execution plan analysis\u{2026}")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if let explainError {
                sqlErrorBanner(explainError)
            } else if let plan = explainPlan {
                DBStudioExplainView(plan: plan)
            } else {
                VStack(spacing: 10) {
                    Image(systemName: "bolt.horizontal.circle")
                        .font(.system(size: 30))
                        .foregroundStyle(theme.palette.tertiaryText)
                    Text("Visual EXPLAIN ANALYZE")
                        .vesperText(.heading, theme)
                        .foregroundStyle(theme.palette.text)
                    Text("Run EXPLAIN on your active SQL query to inspect operator costs, sequential scans, and row estimation skew.")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                        .multilineTextAlignment(.center)
                        .frame(maxWidth: 420)
                    Button("Run EXPLAIN ANALYZE") {
                        Task { await executeExplain() }
                    }
                    .buttonStyle(.vesper(.primary))
                    .disabled(sqlText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
    }

    // MARK: - Tab 4: Table Data & Structure Browser

    @ViewBuilder
    private var tableBrowserTab: some View {
        if let table = selectedTable {
            VStack(spacing: 0) {
                // Header bar
                HStack(spacing: 10) {
                    VStack(alignment: .leading, spacing: 2) {
                        HStack(spacing: 8) {
                            Text(table.name)
                                .vesperText(.heading, theme)
                                .foregroundStyle(theme.palette.text)
                            TonePill(label: table.kind.uppercased(), tone: "neutral")
                            if table.rowEstimate > 0 {
                                TonePill(label: "~\(DBStudioLogic.formatRowEstimate(table.rowEstimate)) rows", tone: "done")
                            }
                        }
                        Text(table.qualifiedName)
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(theme.palette.tertiaryText)
                    }

                    Spacer()

                    Picker("View", selection: $tableSubTab) {
                        ForEach(TableSubTab.allCases) { sub in
                            Text(sub.rawValue).tag(sub)
                        }
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .frame(maxWidth: 380)

                    Button("Query in SQL") {
                        let driver = selectedConnection?.driver ?? "postgres"
                        sqlText = DBStudioLogic.generateSelectSQL(table: table, driver: driver)
                        activeTab = .sql
                    }
                    .buttonStyle(.vesper(.outline))

                    Button("Copy DDL") {
                        copyTableDDL(table)
                    }
                    .buttonStyle(.vesper(.outline))
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 10)
                .background(theme.palette.surface.opacity(0.6))

                Divider().overlay(theme.palette.border)

                switch tableSubTab {
                case .rows:
                    tableRowsBrowserPane(table)
                case .columns:
                    tableColumnsPane(table)
                case .indexes:
                    tableIndexesPane(table)
                case .foreignKeys:
                    tableForeignKeysPane(table)
                case .ddl:
                    tableDDLPane(table)
                }
            }
        } else {
            VStack(spacing: 10) {
                Image(systemName: "tablecells")
                    .font(.system(size: 28))
                    .foregroundStyle(theme.palette.tertiaryText)
                Text("Select a Table")
                    .vesperText(.heading, theme)
                    .foregroundStyle(theme.palette.text)
                Text("Choose any table or view from the left sidebar to browse rows, inspect indexes, and view DDL.")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private func tableRowsBrowserPane(_ table: DBTableSchema) -> some View {
        VStack(spacing: 0) {
            if loadingBrowse && browseResult == nil {
                VStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("Loading rows\u{2026}")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if let browseError {
                QueryErrorView(message: browseError) {
                    Task { await loadBrowseRows() }
                }
            } else if let res = browseResult {
                let activeSortIdx = browseSortCol.flatMap { col in res.columns.firstIndex(of: col) }
                tabularResultsGrid(
                    columns: res.columns,
                    columnTypes: res.columnTypes,
                    rows: res.rows,
                    sortColumnIndex: activeSortIdx,
                    sortAscending: browseSortDir != "desc",
                    onHeaderClick: { idx in
                        guard idx < res.columns.count else { return }
                        let col = res.columns[idx]
                        if browseSortCol == col {
                            browseSortDir = (browseSortDir == "asc") ? "desc" : "asc"
                        } else {
                            browseSortCol = col
                            browseSortDir = "asc"
                        }
                        browseOffset = 0
                    }
                )

                Divider().overlay(theme.palette.border)

                HStack(spacing: 10) {
                    Text("Showing \(browseOffset + 1)\u{2013}\(browseOffset + res.rows.count)")
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(theme.palette.secondaryText)
                    if res.durationMs > 0 {
                        TonePill(label: DBStudioLogic.formatDuration(ms: res.durationMs), tone: "neutral")
                    }
                    Spacer()
                    Button("Previous") {
                        browseOffset = max(0, browseOffset - browsePageSize)
                    }
                    .buttonStyle(.vesper(.outline))
                    .disabled(browseOffset == 0 || loadingBrowse)

                    Button("Next") {
                        browseOffset += browsePageSize
                    }
                    .buttonStyle(.vesper(.outline))
                    .disabled(res.rows.count < browsePageSize || loadingBrowse)
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
                .background(theme.palette.surface.opacity(0.6))
            }
        }
    }

    private func tableColumnsPane(_ table: DBTableSchema) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 6) {
                ForEach(table.columns) { col in
                    HStack(spacing: 10) {
                        HStack(spacing: 4) {
                            if col.isPrimaryKey {
                                TonePill(label: "PK", tone: "human")
                            }
                            if col.isForeignKey {
                                TonePill(label: "FK", tone: "review")
                            }
                        }
                        .frame(width: 68, alignment: .leading)

                        Text(col.name)
                            .vesperText(.body, theme)
                            .fontWeight(.medium)
                            .foregroundStyle(theme.palette.text)
                            .frame(width: 200, alignment: .leading)

                        Text(col.dataType)
                            .font(.system(size: 12, design: .monospaced))
                            .foregroundStyle(theme.palette.secondaryText)
                            .frame(width: 170, alignment: .leading)

                        TonePill(label: col.nullable ? "NULL" : "NOT NULL", tone: col.nullable ? "neutral" : "done")

                        if !col.defaultValue.isEmpty {
                            Text("default: \(col.defaultValue)")
                                .font(.system(size: 11, design: .monospaced))
                                .foregroundStyle(theme.palette.tertiaryText)
                                .lineLimit(1)
                        }

                        Spacer()

                        if col.isForeignKey && !col.referencesTable.isEmpty {
                            Text("\u{2192} \(col.referencesTable).\(col.referencesColumn)")
                                .font(.system(size: 11, design: .monospaced))
                                .foregroundStyle(theme.palette.accent)
                        }
                    }
                    .padding(10)
                    .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
                }
            }
            .padding(16)
        }
    }

    private func tableIndexesPane(_ table: DBTableSchema) -> some View {
        ScrollView {
            if table.indexes.isEmpty {
                Text("No indexes reported for this table.")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                    .padding(24)
            } else {
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(table.indexes) { idx in
                        VStack(alignment: .leading, spacing: 6) {
                            HStack(spacing: 8) {
                                Text(idx.name)
                                    .font(.system(size: theme.pointSize(.body), weight: .semibold, design: .monospaced))
                                    .foregroundStyle(theme.palette.text)
                                if idx.primary { TonePill(label: "PRIMARY", tone: "human") }
                                if idx.unique { TonePill(label: "UNIQUE", tone: "review") }
                                Spacer()
                                Text(idx.columns.joined(separator: ", "))
                                    .font(.system(size: 11, design: .monospaced))
                                    .foregroundStyle(theme.palette.secondaryText)
                            }
                            if !idx.definition.isEmpty {
                                Text(idx.definition)
                                    .font(.system(size: 11, design: .monospaced))
                                    .foregroundStyle(theme.palette.tertiaryText)
                                    .textSelection(.enabled)
                            }
                        }
                        .padding(12)
                        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
                    }
                }
                .padding(16)
            }
        }
    }

    private func tableForeignKeysPane(_ table: DBTableSchema) -> some View {
        let edges = (schemaGraph?.foreignKeys ?? []).filter {
            $0.fromQualifiedTable == table.qualifiedName
                || $0.toQualifiedTable == table.qualifiedName
                || $0.fromTable == table.name
                || $0.toTable == table.name
        }
        return ScrollView {
            if edges.isEmpty {
                Text("No foreign key relationships for this table.")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                    .padding(24)
            } else {
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(edges) { fk in
                        HStack(spacing: 10) {
                            let isOutgoing = fk.fromQualifiedTable == table.qualifiedName || fk.fromTable == table.name
                            TonePill(label: isOutgoing ? "OUTGOING" : "INCOMING", tone: isOutgoing ? "review" : "done")
                            Text("\(fk.fromQualifiedTable).\(fk.fromColumn)")
                                .font(.system(size: 12, weight: .medium, design: .monospaced))
                                .foregroundStyle(theme.palette.text)
                            Image(systemName: "arrow.right")
                                .font(.system(size: 11))
                                .foregroundStyle(theme.palette.tertiaryText)
                            Text("\(fk.toQualifiedTable).\(fk.toColumn)")
                                .font(.system(size: 12, weight: .medium, design: .monospaced))
                                .foregroundStyle(theme.palette.accent)
                            Spacer()
                            if !fk.constraintName.isEmpty {
                                Text(fk.constraintName)
                                    .font(.system(size: 11, design: .monospaced))
                                    .foregroundStyle(theme.palette.tertiaryText)
                            }
                        }
                        .padding(10)
                        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
                    }
                }
                .padding(16)
            }
        }
    }

    private func tableDDLPane(_ table: DBTableSchema) -> some View {
        ScrollView {
            Text(table.ddl.isEmpty ? "-- No DDL available" : table.ddl)
                .font(.system(size: 12, design: .monospaced))
                .foregroundStyle(theme.palette.text)
                .textSelection(.enabled)
                .padding(14)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
                .padding(16)
        }
    }

    // MARK: - API Actions

    private func refreshAll() async {
        await loadConnections(selectDefaultIfNeeded: false)
        if let id = selectedConnectionId {
            async let s: Void = loadSchema(connectionId: id)
            async let q: Void = loadSavedQueries(connectionKey: id)
            _ = await (s, q)
            if activeTab == .browse && tableSubTab == .rows {
                await loadBrowseRows()
            }
        }
    }

    private func loadConnections(selectDefaultIfNeeded: Bool) async {
        guard let client = context.store.client else { return }
        loadingConnections = true
        connectionsError = nil
        defer { loadingConnections = false }
        do {
            let resp = try await client.send(DBStudioAPI.listConnections())
            connections = resp.connections
            if selectDefaultIfNeeded || (selectedConnectionId != nil && !connections.contains(where: { $0.id == selectedConnectionId })) {
                selectedConnectionId = connections.first(where: \.isBuiltin)?.id ?? connections.first?.id
            }
        } catch {
            connectionsError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func loadSchema(connectionId: String) async {
        guard let client = context.store.client else { return }
        loadingSchema = true
        schemaError = nil
        defer { loadingSchema = false }
        do {
            schemaGraph = try await client.send(DBStudioAPI.inspectSchema(connectionId: connectionId))
        } catch {
            schemaError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func loadSavedQueries(connectionKey: String) async {
        guard let client = context.store.client else { return }
        do {
            let resp = try await client.send(DBStudioAPI.listSavedQueries(connectionKey: connectionKey))
            savedQueries = resp.queries
        } catch {
            // Non-fatal: keep existing list
        }
    }

    private func executeCurrentSQL() async {
        guard let client = context.store.client, let conn = selectedConnection else { return }
        let trimmed = sqlText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }

        runningQuery = true
        queryError = nil
        resultSortColumnIndex = nil
        defer { runningQuery = false }
        do {
            queryResult = try await client.send(
                DBStudioAPI.runQuery(
                    connectionId: conn.id,
                    sql: trimmed,
                    readOnly: effectiveReadOnly
                ),
                timeout: 35
            )
            activeTab = .sql
        } catch {
            queryError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func executeExplain() async {
        guard let client = context.store.client, let conn = selectedConnection else { return }
        let trimmed = sqlText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }

        runningExplain = true
        explainError = nil
        activeTab = .explain
        defer { runningExplain = false }
        do {
            explainPlan = try await client.send(
                DBStudioAPI.explainQuery(connectionId: conn.id, sql: trimmed, analyze: explainAnalyze),
                timeout: 35
            )
        } catch {
            explainError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func loadBrowseRows() async {
        guard let client = context.store.client,
              let conn = selectedConnection,
              let table = selectedTable
        else { return }
        loadingBrowse = true
        browseError = nil
        defer { loadingBrowse = false }
        do {
            browseResult = try await client.send(
                DBStudioAPI.browseTable(
                    connectionId: conn.id,
                    schema: table.schema,
                    table: table.name,
                    limit: browsePageSize,
                    offset: browseOffset,
                    sortCol: browseSortCol,
                    sortDir: browseSortCol != nil ? browseSortDir : nil
                )
            )
        } catch {
            browseError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func testConnection(id: String) async {
        guard let client = context.store.client else { return }
        do {
            let res = try await client.send(DBStudioAPI.testConnection(id: id))
            if res.ok {
                showToast(
                    id: "db.test.\(id)",
                    title: "Connection OK (\(DBStudioLogic.formatDuration(ms: res.latencyMs)))",
                    description: res.serverVersion.isEmpty ? nil : res.serverVersion,
                    tone: .success
                )
            } else {
                showToast(
                    id: "db.test.\(id)",
                    title: "Connection Failed",
                    description: res.error,
                    tone: .error
                )
            }
        } catch {
            showToast(
                id: "db.test.\(id)",
                title: "Test Failed",
                description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                tone: .error
            )
        }
    }

    private func deleteConnection(_ target: DBConnection) async {
        guard let client = context.store.client else { return }
        do {
            _ = try await client.send(DBStudioAPI.deleteConnection(id: target.id))
            connections.removeAll { $0.id == target.id }
            if selectedConnectionId == target.id {
                selectedConnectionId = connections.first(where: \.isBuiltin)?.id ?? connections.first?.id
            }
            connectionPendingDelete = nil
            showToast(id: "db.del.conn", title: "Connection Removed", description: target.name, tone: .neutral)
        } catch {
            showToast(
                id: "db.del.conn.err",
                title: "Couldn\u{2019}t Delete Connection",
                description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                tone: .error
            )
        }
    }

    private func deleteSavedQuery(_ target: DBSavedQuery) async {
        guard let client = context.store.client else { return }
        do {
            _ = try await client.send(DBStudioAPI.deleteSavedQuery(id: target.id))
            savedQueries.removeAll { $0.id == target.id }
            if selectedQueryId == target.id { selectedQueryId = nil }
            queryPendingDelete = nil
            showToast(id: "db.del.query", title: "Query Deleted", description: target.title, tone: .neutral)
        } catch {
            showToast(
                id: "db.del.query.err",
                title: "Couldn\u{2019}t Delete Query",
                description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                tone: .error
            )
        }
    }

    private func exportResultsToSheet(_ result: DBQueryResult) async {
        guard let client = context.store.client, let conn = selectedConnection else { return }
        exportingSheet = true
        defer { exportingSheet = false }
        do {
            let resp = try await client.send(
                DBStudioAPI.exportToSheet(
                    connectionId: conn.id,
                    title: "\(conn.name) Query Export",
                    sql: nil,
                    columns: result.columns,
                    rows: result.rows
                )
            )
            showToast(
                id: "db.export.sheet",
                title: "Exported to Sheet",
                description: "\(resp.rowCount) rows exported to \"\(resp.title)\".",
                tone: .success
            )
            if !resp.href.isEmpty {
                context.navigate(resp.href)
            }
        } catch {
            showToast(
                id: "db.export.sheet.err",
                title: "Export Failed",
                description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                tone: .error
            )
        }
    }

    private func askPersonaWithSchemaContext() async {
        guard !askingPersona else { return }
        askingPersona = true
        defer { askingPersona = false }

        let focusedTables: [DBTableSchema] = selectedTable.map { [$0] } ?? []
        let prompt = DBStudioLogic.buildPersonaSchemaPrompt(
            connection: selectedConnection,
            schema: schemaGraph,
            selectedTables: focusedTables,
            sql: sqlText,
            lastError: queryError ?? explainError,
            explainPlan: explainPlan
        )

        do {
            let created = try await context.store.mutate(
                API.createChat(body: API.NewChat()),
                invalidating: QueryInvalidation(resources: ["chats"])
            )
            _ = try await context.store.mutate(
                API.postChatMessage(
                    id: created.id,
                    body: API.NewChatMessage(body: prompt)
                ),
                invalidating: QueryInvalidation(resources: ["chats"])
            )
            context.navigate("/chat/\(created.id)")
        } catch {
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(prompt, forType: .string)
            showToast(
                id: "db.persona.fallback",
                title: "Copied Schema Prompt to Clipboard",
                description: "Couldn\u{2019}t open a new chat automatically; paste into any chat.",
                tone: .error
            )
        }
    }

    private func copyTableDDL(_ table: DBTableSchema) {
        let ddl = table.ddl.isEmpty ? "-- No DDL available for \(table.qualifiedName)" : table.ddl
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(ddl, forType: .string)
        showToast(id: "db.copy.ddl", title: "Copied DDL", description: table.qualifiedName, tone: .success)
    }

    private func showToast(id: String, title: String, description: String? = nil, tone: ToastTone) {
        context.showToast(ToastItemModel(id: id, title: title, description: description, tone: tone))
    }
}

// MARK: - Add Connection Sheet

private struct AddDBConnectionSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let onCreated: (DBConnection) -> Void

    @State private var name = ""
    @State private var driver = "postgres"
    @State private var dsn = ""
    @State private var sqlitePath = ""
    @State private var readOnlyDefault = true
    @State private var color = "#6366f1"
    @State private var saving = false
    @State private var errorMessage: String?

    private let colorSwatches = ["#6366f1", "#10b981", "#f59e0b", "#ef4444", "#06b6d4", "#ec4899"]

    private var canSubmit: Bool {
        let trimmedName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedName.isEmpty, !saving else { return false }
        if driver == "postgres" {
            return !dsn.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
        return !sqlitePath.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack {
                Text("Add Database Connection")
                    .vesperText(.heading, theme)
                    .foregroundStyle(theme.palette.text)
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper(.outline))
            }

            VStack(alignment: .leading, spacing: 12) {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Connection Name")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    TextField("e.g. Production Replica", text: $name)
                        .textFieldStyle(.roundedBorder)
                }

                VStack(alignment: .leading, spacing: 4) {
                    Text("Driver")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    Picker("Driver", selection: $driver) {
                        Text("PostgreSQL").tag("postgres")
                        Text("SQLite").tag("sqlite")
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                }

                if driver == "postgres" {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("PostgreSQL DSN")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        SecureField("postgres://user:pass@host:5432/dbname?sslmode=require", text: $dsn)
                            .textFieldStyle(.roundedBorder)
                        HStack(spacing: 5) {
                            Image(systemName: "lock.shield.fill")
                                .font(.system(size: 10))
                                .foregroundStyle(theme.swiftUIColor("pill-done-fg", fallback: .green))
                            Text("Encrypted at rest with AES-256-GCM via SECRETS_KEY.")
                                .font(.system(size: 11))
                                .foregroundStyle(theme.palette.tertiaryText)
                        }
                    }
                } else {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("SQLite File Path")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        TextField("/absolute/path/to/database.sqlite", text: $sqlitePath)
                            .textFieldStyle(.roundedBorder)
                    }
                }

                Toggle("Open in Read-Only mode by default", isOn: $readOnlyDefault)
                    .vesperText(.small, theme)

                VStack(alignment: .leading, spacing: 6) {
                    Text("Accent Color")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    HStack(spacing: 8) {
                        ForEach(colorSwatches, id: \.self) { hex in
                            Button {
                                color = hex
                            } label: {
                                Circle()
                                    .fill(Color(cssHex: hex) ?? theme.palette.accent)
                                    .frame(width: 22, height: 22)
                                    .overlay(
                                        Circle()
                                            .stroke(theme.palette.text, lineWidth: color == hex ? 2.5 : 0)
                                            .padding(-2)
                                    )
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }

                if let errorMessage {
                    Text(errorMessage)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                }
            }

            HStack {
                Spacer()
                Button(saving ? "Testing & Saving\u{2026}" : "Test & Save") {
                    Task { await saveAndTest() }
                }
                .buttonStyle(.vesper(.primary))
                .disabled(!canSubmit)
            }
        }
        .padding(20)
        .frame(width: 460)
        .background(theme.palette.surface)
    }

    private func saveAndTest() async {
        guard let client = context.store.client else { return }
        saving = true
        errorMessage = nil
        defer { saving = false }
        do {
            let input = DBCreateConnectionInput(
                name: name.trimmingCharacters(in: .whitespacesAndNewlines),
                driver: driver,
                dsn: driver == "postgres" ? dsn.trimmingCharacters(in: .whitespacesAndNewlines) : nil,
                sqlitePath: driver == "sqlite" ? sqlitePath.trimmingCharacters(in: .whitespacesAndNewlines) : nil,
                readOnlyDefault: readOnlyDefault,
                color: color
            )
            let created = try await client.send(DBStudioAPI.createConnection(input))
            let test = try? await client.send(DBStudioAPI.testConnection(id: created.id))
            if let test, test.ok {
                context.showToast(ToastItemModel(
                    id: "db.conn.created",
                    title: "Connected to \(created.name)",
                    description: "\(DBStudioLogic.formatDuration(ms: test.latencyMs))\(test.serverVersion.isEmpty ? "" : " · \(test.serverVersion)")",
                    tone: .success
                ))
            } else {
                context.showToast(ToastItemModel(
                    id: "db.conn.created",
                    title: "Saved \(created.name)",
                    description: test?.error.isEmpty == false ? test?.error : nil,
                    tone: .neutral
                ))
            }
            onCreated(created)
            dismiss()
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}

// MARK: - Save Query Sheet

private struct SaveDBQuerySheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let connectionKey: String
    let sqlText: String
    let lastRunMs: Int?
    let lastRowCount: Int?
    let onSaved: (DBSavedQuery) -> Void

    @State private var title = ""
    @State private var description = ""
    @State private var saving = false
    @State private var errorMessage: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("Save SQL Query")
                    .vesperText(.heading, theme)
                    .foregroundStyle(theme.palette.text)
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper(.outline))
            }

            VStack(alignment: .leading, spacing: 10) {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Title")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    TextField("e.g. Active Sessions by Workspace", text: $title)
                        .textFieldStyle(.roundedBorder)
                }

                VStack(alignment: .leading, spacing: 4) {
                    Text("Description (optional)")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    TextField("What does this query measure?", text: $description)
                        .textFieldStyle(.roundedBorder)
                }

                VStack(alignment: .leading, spacing: 4) {
                    Text("SQL Preview")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    ScrollView {
                        Text(sqlText)
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(theme.palette.secondaryText)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(8)
                    }
                    .frame(height: 110)
                    .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
                }

                if let errorMessage {
                    Text(errorMessage)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                }
            }

            HStack {
                Spacer()
                Button(saving ? "Saving\u{2026}" : "Save Query") {
                    Task { await save() }
                }
                .buttonStyle(.vesper(.primary))
                .disabled(saving || title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(20)
        .frame(width: 440)
        .background(theme.palette.surface)
    }

    private func save() async {
        guard let client = context.store.client else { return }
        saving = true
        errorMessage = nil
        defer { saving = false }
        do {
            let input = DBSaveQueryInput(
                connectionKey: connectionKey,
                title: title.trimmingCharacters(in: .whitespacesAndNewlines),
                description: description.trimmingCharacters(in: .whitespacesAndNewlines),
                sqlText: sqlText,
                lastRunMs: lastRunMs,
                lastRowCount: lastRowCount
            )
            let saved = try await client.send(DBStudioAPI.saveQuery(input))
            context.showToast(ToastItemModel(
                id: "db.query.saved",
                title: "Query Saved",
                description: saved.title,
                tone: .success
            ))
            onSaved(saved)
            dismiss()
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}
