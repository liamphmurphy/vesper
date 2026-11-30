import AppKit
import SwiftUI
import UniformTypeIdentifiers
import VesperCore

// MARK: - Live Knowledge Base Binding Sheet

/// Modal to link a worksheet tab to a live Knowledge Base (`=BASE("Name")` or saved Base)
/// with optional two-way frontmatter sync, and to manage existing bindings on the workbook.
struct SheetsBaseBindingSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let workbookId: String
    let defaultSheetName: String
    @Binding var bindings: [SheetBaseBinding]
    let onSynced: (SheetBaseBindResult) -> Void

    @State private var availableBases: [KnowledgeBase] = []
    @State private var loadingBases = true
    @State private var selectedBaseId: String = ""
    @State private var customBaseInput = ""
    @State private var sheetName = ""
    @State private var twoWay = true
    @State private var busy = false
    @State private var busyBindingId: String?
    @State private var errorMessage: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                HStack(spacing: 8) {
                    Image(systemName: "link.badge.plus")
                        .foregroundStyle(theme.palette.accent)
                    Text("Link Knowledge Base")
                        .vesperText(.heading, theme)
                }
                Spacer()
                Button("Done") { dismiss() }
                    .buttonStyle(.vesper())
                    .keyboardShortcut(.cancelAction)
            }

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    // Create / update binding form
                    VStack(alignment: .leading, spacing: 10) {
                        Text("Bind a Knowledge Base to a Sheet Tab")
                            .vesperText(.body, theme)
                            .fontWeight(.semibold)

                        VStack(alignment: .leading, spacing: 4) {
                            Text("Choose Existing Base")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                            if loadingBases {
                                ProgressView().controlSize(.small)
                            } else if availableBases.isEmpty {
                                Text("No saved Knowledge Bases found. Enter =BASE(\"Name\") below.")
                                    .vesperText(.small, theme)
                                    .foregroundStyle(theme.palette.tertiaryText)
                            } else {
                                Picker("Knowledge Base", selection: $selectedBaseId) {
                                    Text("Custom =BASE(\"\u{2026}\")").tag("")
                                    ForEach(availableBases) { base in
                                        Text(base.name.isEmpty ? "Untitled Base" : base.name).tag(base.id)
                                    }
                                }
                                .labelsHidden()
                                .onChange(of: selectedBaseId) { _, nextId in
                                    if let base = availableBases.first(where: { $0.id == nextId }) {
                                        customBaseInput = "=BASE(\"\(base.name)\")"
                                        if sheetName.trimmingCharacters(in: .whitespaces).isEmpty || sheetName == defaultSheetName {
                                            sheetName = base.name
                                        }
                                    }
                                }
                            }
                        }

                        VStack(alignment: .leading, spacing: 4) {
                            Text("Base Formula or Name")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                            TextField("=BASE(\"Projects\")", text: $customBaseInput)
                                .textFieldStyle(.roundedBorder)
                                .font(.system(size: theme.pointSize(.body), design: .monospaced))
                        }

                        VStack(alignment: .leading, spacing: 4) {
                            Text("Target Sheet Tab")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                            TextField("Sheet tab name", text: $sheetName)
                                .textFieldStyle(.roundedBorder)
                        }

                        Toggle(isOn: $twoWay) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text("Two-Way Frontmatter Sync")
                                    .vesperText(.body, theme)
                                Text("Edits made in this sheet automatically push back to Knowledge page frontmatter.")
                                    .vesperText(.small, theme)
                                    .foregroundStyle(theme.palette.secondaryText)
                            }
                        }

                        HStack {
                            Spacer()
                            Button {
                                Task { await bindSelectedBase() }
                            } label: {
                                if busy {
                                    ProgressView().controlSize(.small)
                                } else {
                                    Label("Link & Sync Base", systemImage: "arrow.triangle.2.circlepath")
                                }
                            }
                            .buttonStyle(.vesper(.primary))
                            .disabled(busy || (selectedBaseId.isEmpty && customBaseInput.trimmingCharacters(in: .whitespaces).isEmpty))
                        }
                    }
                    .padding(12)
                    .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))

                    // Existing bindings list
                    VStack(alignment: .leading, spacing: 8) {
                        HStack {
                            Text("Active Bindings (\(bindings.count))")
                                .vesperText(.body, theme)
                                .fontWeight(.semibold)
                            Spacer()
                        }

                        if bindings.isEmpty {
                            Text("No Knowledge Bases are linked to this workbook yet.")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.tertiaryText)
                                .padding(.vertical, 8)
                        } else {
                            ForEach(bindings) { binding in
                                bindingRow(binding)
                            }
                        }
                    }
                }
            }
        }
        .padding(20)
        .frame(width: 560, height: 540)
        .background(theme.palette.surface)
        .task {
            if sheetName.isEmpty {
                sheetName = defaultSheetName
            }
            await loadAvailableBases()
        }
    }

    private func bindingRow(_ binding: SheetBaseBinding) -> some View {
        let isBusy = busyBindingId == binding.id
        return HStack(spacing: 10) {
            Image(systemName: "tablecells.badge.ellipsis")
                .foregroundStyle(theme.palette.accent)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(binding.baseName.isEmpty ? "Inline Base" : binding.baseName)
                        .vesperText(.body, theme)
                        .fontWeight(.medium)
                    TonePill(label: binding.sheetName, tone: "neutral")
                    TonePill(label: binding.twoWay ? "Two-Way" : "Read-Only", tone: binding.twoWay ? "done" : "neutral")
                }
                Text(syncSubtitle(binding))
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
            }
            Spacer()
            if isBusy {
                ProgressView().controlSize(.small)
            }
            Button("Sync Now") {
                Task { await syncBinding(binding) }
            }
            .buttonStyle(.vesper())
            .disabled(isBusy)

            Button {
                Task { await unlinkBinding(binding) }
            } label: {
                Image(systemName: "trash")
            }
            .buttonStyle(.vesper(.danger))
            .disabled(isBusy)
            .help("Unlink Base")
        }
        .padding(10)
        .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
    }

    private func syncSubtitle(_ binding: SheetBaseBinding) -> String {
        if let ts = binding.lastSyncedAt, !ts.isEmpty {
            return "Last synced: \(SheetTimestampFormatter.short(ts))"
        }
        return "Not synced yet"
    }

    private func loadAvailableBases() async {
        guard let client = context.store.client else {
            loadingBases = false
            return
        }
        loadingBases = true
        defer { loadingBases = false }
        if let res = try? await client.send(KnowledgeBasesAPI.listBases()) {
            availableBases = res.bases
        }
    }

    private func bindSelectedBase() async {
        guard let client = context.store.client else {
            errorMessage = APIError.unauthorized.userMessage
            return
        }
        busy = true
        errorMessage = nil
        defer { busy = false }

        let targetSheet = sheetName.trimmingCharacters(in: .whitespacesAndNewlines)
        let baseIdArg = selectedBaseId.isEmpty ? nil : selectedBaseId
        let baseNameArg = customBaseInput.trimmingCharacters(in: .whitespacesAndNewlines)

        do {
            let res = try await client.send(
                SheetsDataAPI.bindBase(
                    workbookId: workbookId,
                    sheetName: targetSheet,
                    baseId: baseIdArg,
                    baseName: baseNameArg.isEmpty ? nil : baseNameArg,
                    twoWay: twoWay
                )
            )
            if let idx = bindings.firstIndex(where: { $0.id == res.binding.id }) {
                bindings[idx] = res.binding
            } else {
                bindings.append(res.binding)
            }
            onSynced(res)
            context.showToast(ToastItemModel(
                id: "sheets.base.bind.\(res.binding.id)",
                title: "Linked \"\(res.binding.baseName)\"",
                description: "Synced \(res.rowsSynced) rows into \"\(res.binding.sheetName)\"",
                tone: .success
            ))
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func syncBinding(_ binding: SheetBaseBinding) async {
        guard let client = context.store.client else { return }
        busyBindingId = binding.id
        errorMessage = nil
        defer { busyBindingId = nil }
        do {
            let res = try await client.send(SheetsDataAPI.syncBinding(workbookId: workbookId, bindingId: binding.id))
            if let idx = bindings.firstIndex(where: { $0.id == res.binding.id }) {
                bindings[idx] = res.binding
            }
            onSynced(res)
            context.showToast(ToastItemModel(
                id: "sheets.base.sync.\(binding.id)",
                title: "Synced \"\(res.binding.baseName)\"",
                description: "\(res.rowsSynced) rows updated",
                tone: .success
            ))
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func unlinkBinding(_ binding: SheetBaseBinding) async {
        guard let client = context.store.client else { return }
        busyBindingId = binding.id
        errorMessage = nil
        defer { busyBindingId = nil }
        do {
            _ = try await client.send(SheetsDataAPI.deleteBinding(workbookId: workbookId, bindingId: binding.id))
            bindings.removeAll { $0.id == binding.id }
            context.showToast(ToastItemModel(
                id: "sheets.base.unlink.\(binding.id)",
                title: "Unlinked \"\(binding.baseName)\"",
                tone: .neutral
            ))
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}

// MARK: - Smart Import & Refreshable HTTP Feeds Sheet

/// Two-tab modal for:
/// 1) Smart Statement / File Import (CSV, OFX/QFX, QIF, PDF Bank Statement) with dedup, rules, and local-only AI categorization.
/// 2) Refreshable HTTP Client Data Feeds bound to saved HTTP requests with JSONPath extraction.
struct SheetsFeedsAndImportSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    enum Tab: String, CaseIterable {
        case importFile = "Import Statement / File"
        case httpFeeds = "Refreshable HTTP Feeds"
    }

    enum ImportKind: String, CaseIterable, Identifiable {
        case csv = "csv"
        case ofx = "ofx"
        case qif = "qif"
        case pdfStatement = "pdf_statement"

        var id: String { rawValue }
        var label: String {
            switch self {
            case .csv: return "CSV"
            case .ofx: return "OFX / QFX"
            case .qif: return "QIF"
            case .pdfStatement: return "PDF Statement"
            }
        }
    }

    let workbookId: String
    let defaultSheetName: String
    @Binding var feeds: [SheetDataFeed]
    let onImported: (SheetSmartImportResult) -> Void

    @State private var selectedTab: Tab = .importFile
    @State private var errorMessage: String?

    // Tab 1: Import Statement / File state
    @State private var importKind: ImportKind = .csv
    @State private var importSheetName = ""
    @State private var importText = ""
    @State private var importBase64: String?
    @State private var pickedFileName: String?
    @State private var pickedFileBytes: Int = 0
    @State private var importDedupCols = ""
    @State private var importRules: [SheetCategoryRule] = []
    @State private var importAutoLocal = false
    @State private var importing = false
    @State private var lastImportSummary: SheetSmartImportResult?

    // Tab 2: Refreshable HTTP Feeds state
    @State private var savedRequests: [SavedHttpRequestChoice] = []
    @State private var loadingRequests = false
    @State private var runningFeedId: String?
    @State private var newFeedName = ""
    @State private var newFeedSheetName = ""
    @State private var selectedRequestId = ""
    @State private var newFeedJsonPath = ""
    @State private var newFeedDedupCols = ""
    @State private var newFeedRules: [SheetCategoryRule] = []
    @State private var newFeedAutoLocal = false
    @State private var creatingFeed = false

    private struct SavedHttpRequestChoice: Identifiable, Hashable {
        let id: String
        let label: String
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                HStack(spacing: 8) {
                    Image(systemName: "arrow.down.doc.fill")
                        .foregroundStyle(theme.palette.accent)
                    Text("Feeds & Smart Import")
                        .vesperText(.heading, theme)
                }
                Spacer()
                Button("Done") { dismiss() }
                    .buttonStyle(.vesper())
                    .keyboardShortcut(.cancelAction)
            }

            Picker("Mode", selection: $selectedTab) {
                ForEach(Tab.allCases, id: \.self) { tab in
                    Text(tab.rawValue).tag(tab)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            if selectedTab == .importFile {
                importFileTab
            } else {
                httpFeedsTab
            }
        }
        .padding(20)
        .frame(width: 660, height: 620)
        .background(theme.palette.surface)
        .onAppear {
            if importSheetName.isEmpty {
                importSheetName = defaultSheetName.isEmpty ? "Transactions" : defaultSheetName
            }
            if newFeedSheetName.isEmpty {
                newFeedSheetName = defaultSheetName.isEmpty ? "Feed" : defaultSheetName
            }
        }
        .task {
            await loadSavedHttpRequests()
        }
    }

    // MARK: Tab 1 — Import Statement / File

    private var importFileTab: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                if let summary = lastImportSummary {
                    HStack(spacing: 8) {
                        Image(systemName: "checkmark.circle.fill")
                            .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                        Text("Imported \(summary.rowsImported) \u{00B7} Skipped \(summary.rowsSkippedDup) duplicates \u{00B7} Categorized \(summary.totalCategorized)")
                            .vesperText(.body, theme)
                            .fontWeight(.medium)
                        Spacer()
                    }
                    .padding(10)
                    .background(theme.swiftUIColor("state-done", fallback: .green).opacity(0.12), in: RoundedRectangle(cornerRadius: 8))
                }

                HStack(spacing: 12) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("Format")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        Picker("Format", selection: $importKind) {
                            ForEach(ImportKind.allCases) { kind in
                                Text(kind.label).tag(kind)
                            }
                        }
                        .pickerStyle(.segmented)
                        .labelsHidden()
                    }
                }

                HStack(spacing: 10) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("Target Sheet")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        TextField("Transactions", text: $importSheetName)
                            .textFieldStyle(.roundedBorder)
                    }

                    VStack(alignment: .leading, spacing: 4) {
                        Text("Dedup Columns (optional, comma-separated)")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        TextField("Auto (fitid or date, description, amount)", text: $importDedupCols)
                            .textFieldStyle(.roundedBorder)
                    }
                }

                VStack(alignment: .leading, spacing: 6) {
                    HStack {
                        Text(importKind == .pdfStatement ? "PDF Bank Statement File" : "File or Pasted Statement")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        Spacer()
                        Button {
                            pickStatementFile()
                        } label: {
                            Label("Choose File\u{2026}", systemImage: "folder")
                        }
                        .buttonStyle(.vesper())
                    }

                    if importKind == .pdfStatement && importBase64 != nil {
                        HStack(spacing: 8) {
                            Image(systemName: "doc.richtext")
                                .foregroundStyle(theme.palette.accent)
                            Text(pickedFileName ?? "Selected PDF")
                                .vesperText(.body, theme)
                                .fontWeight(.medium)
                            TonePill(label: ByteCountFormatter.string(fromByteCount: Int64(pickedFileBytes), countStyle: .file), tone: "neutral")
                            Spacer()
                            Button("Clear") {
                                importBase64 = nil
                                pickedFileName = nil
                                pickedFileBytes = 0
                            }
                            .buttonStyle(.vesper())
                        }
                        .padding(10)
                        .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
                    } else {
                        TextEditor(text: $importText)
                            .font(.system(size: theme.pointSize(.small), design: .monospaced))
                            .frame(height: 120)
                            .scrollContentBackground(.hidden)
                            .padding(6)
                            .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
                    }
                }

                CategoryRulesEditor(rules: $importRules)

                Toggle(isOn: $importAutoLocal) {
                    HStack(spacing: 6) {
                        Text("Auto-Categorize with Local Model")
                            .vesperText(.body, theme)
                        TonePill(label: "Local Only \u{1F512}", tone: "done")
                    }
                }
                Text("Uncategorized rows are classified strictly by your configured local model; financial data never leaves your machine.")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.tertiaryText)

                HStack {
                    Spacer()
                    Button {
                        Task { await runSmartImport() }
                    } label: {
                        if importing {
                            ProgressView().controlSize(.small)
                        } else {
                            Label("Import & Deduplicate", systemImage: "square.and.arrow.down")
                        }
                    }
                    .buttonStyle(.vesper(.primary))
                    .disabled(importing || (importBase64 == nil && importText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty))
                }
            }
        }
    }

    // MARK: Tab 2 — Refreshable HTTP Feeds

    private var httpFeedsTab: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                // Saved feeds list
                VStack(alignment: .leading, spacing: 8) {
                    Text("Configured Feeds (\(feeds.count))")
                        .vesperText(.body, theme)
                        .fontWeight(.semibold)

                    if feeds.isEmpty {
                        Text("No refreshable HTTP feeds on this workbook yet.")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.tertiaryText)
                            .padding(.vertical, 6)
                    } else {
                        ForEach(feeds) { feed in
                            feedRow(feed)
                        }
                    }
                }

                Divider().overlay(theme.palette.border)

                // New HTTP Feed form
                VStack(alignment: .leading, spacing: 10) {
                    Text("New HTTP Client Feed")
                        .vesperText(.body, theme)
                        .fontWeight(.semibold)

                    HStack(spacing: 10) {
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Feed Name")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                            TextField("Stripe Charges", text: $newFeedName)
                                .textFieldStyle(.roundedBorder)
                        }
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Target Sheet")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                            TextField("Revenue", text: $newFeedSheetName)
                                .textFieldStyle(.roundedBorder)
                        }
                    }

                    VStack(alignment: .leading, spacing: 4) {
                        Text("Saved HTTP Client Request")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        if loadingRequests {
                            ProgressView().controlSize(.small)
                        } else if savedRequests.isEmpty {
                            Text("No saved HTTP Client requests found. Save a request in the HTTP Client first.")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.tertiaryText)
                        } else {
                            Picker("HTTP Request", selection: $selectedRequestId) {
                                Text("Select a saved request\u{2026}").tag("")
                                ForEach(savedRequests) { req in
                                    Text(req.label).tag(req.id)
                                }
                            }
                            .labelsHidden()
                        }
                    }

                    HStack(spacing: 10) {
                        VStack(alignment: .leading, spacing: 4) {
                            Text("JSONPath (optional)")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                            TextField("data.items", text: $newFeedJsonPath)
                                .textFieldStyle(.roundedBorder)
                                .font(.system(size: theme.pointSize(.body), design: .monospaced))
                        }
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Dedup Key Columns (comma-separated)")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                            TextField("id", text: $newFeedDedupCols)
                                .textFieldStyle(.roundedBorder)
                        }
                    }

                    CategoryRulesEditor(rules: $newFeedRules)

                    Toggle(isOn: $newFeedAutoLocal) {
                        HStack(spacing: 6) {
                            Text("Auto-Categorize with Local Model")
                                .vesperText(.body, theme)
                            TonePill(label: "Local Only \u{1F512}", tone: "done")
                        }
                    }

                    HStack {
                        Spacer()
                        Button {
                            Task { await createHttpFeed() }
                        } label: {
                            if creatingFeed {
                                ProgressView().controlSize(.small)
                            } else {
                                Label("Save HTTP Feed", systemImage: "plus")
                            }
                        }
                        .buttonStyle(.vesper(.primary))
                        .disabled(creatingFeed || newFeedName.trimmingCharacters(in: .whitespaces).isEmpty || selectedRequestId.isEmpty)
                    }
                }
                .padding(12)
                .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
            }
        }
    }

    private func feedRow(_ feed: SheetDataFeed) -> some View {
        let isRunning = runningFeedId == feed.id
        let statusTone: String = {
            switch feed.lastStatus.lowercased() {
            case "ok", "success": return "done"
            case "error", "failed": return "blocked"
            default: return "neutral"
            }
        }()

        return HStack(spacing: 10) {
            Image(systemName: "bolt.horizontal.circle")
                .foregroundStyle(theme.palette.accent)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(feed.name)
                        .vesperText(.body, theme)
                        .fontWeight(.medium)
                    TonePill(label: feed.sheetName, tone: "neutral")
                    if !feed.lastStatus.isEmpty {
                        TonePill(label: feed.lastStatus, tone: statusTone)
                    }
                    if feed.autoCategorizeLocal {
                        TonePill(label: "Local \u{1F512}", tone: "done")
                    }
                }
                HStack(spacing: 8) {
                    if !feed.jsonPath.isEmpty {
                        Text("$.\(feed.jsonPath)")
                            .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                            .foregroundStyle(theme.palette.secondaryText)
                    }
                    Text("\(feed.rowsImported) rows imported")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    if let lastRun = feed.lastRunAt, !lastRun.isEmpty {
                        Text("\u{00B7} \(SheetTimestampFormatter.short(lastRun))")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                }
                if !feed.lastError.isEmpty {
                    Text(feed.lastError)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                        .lineLimit(2)
                }
            }
            Spacer()
            if isRunning {
                ProgressView().controlSize(.small)
            }
            Button("Run Now") {
                Task { await runFeed(feed) }
            }
            .buttonStyle(.vesper(.primary))
            .disabled(isRunning || feed.kind != "http_request")

            Button {
                Task { await deleteFeed(feed) }
            } label: {
                Image(systemName: "trash")
            }
            .buttonStyle(.vesper(.danger))
            .disabled(isRunning)
            .help("Delete feed")
        }
        .padding(10)
        .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
    }

    // MARK: Actions

    private func pickStatementFile() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [
            UTType.commaSeparatedText,
            UTType.plainText,
            UTType.pdf,
            UTType(filenameExtension: "ofx"),
            UTType(filenameExtension: "qfx"),
            UTType(filenameExtension: "qif"),
        ].compactMap { $0 }
        panel.allowsMultipleSelection = false
        guard panel.runModal() == .OK, let url = panel.url else { return }

        let ext = url.pathExtension.lowercased()
        switch ext {
        case "ofx", "qfx":
            importKind = .ofx
        case "qif":
            importKind = .qif
        case "pdf":
            importKind = .pdfStatement
        default:
            importKind = .csv
        }

        let stem = url.deletingPathExtension().lastPathComponent
        if !stem.isEmpty {
            importSheetName = stem
        }

        if importKind == .pdfStatement {
            if let data = try? Data(contentsOf: url) {
                importBase64 = data.base64EncodedString()
                pickedFileName = url.lastPathComponent
                pickedFileBytes = data.count
                importText = ""
            }
        } else if let text = try? String(contentsOf: url, encoding: .utf8) {
            importText = text
            importBase64 = nil
            pickedFileName = url.lastPathComponent
            pickedFileBytes = text.utf8.count
        }
    }

    private func parseCommaList(_ raw: String) -> [String] {
        raw.split(separator: ",")
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
    }

    private func runSmartImport() async {
        guard let client = context.store.client else {
            errorMessage = APIError.unauthorized.userMessage
            return
        }
        importing = true
        errorMessage = nil
        defer { importing = false }

        let dedup = parseCommaList(importDedupCols)
        let validRules = importRules.filter {
            !$0.pattern.trimmingCharacters(in: .whitespaces).isEmpty &&
            !$0.category.trimmingCharacters(in: .whitespaces).isEmpty
        }

        do {
            let res = try await client.send(
                SheetsDataAPI.importSmart(
                    workbookId: workbookId,
                    sheetName: importSheetName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "Transactions" : importSheetName.trimmingCharacters(in: .whitespacesAndNewlines),
                    kind: importKind.rawValue,
                    content: importBase64 == nil ? importText : nil,
                    contentBase64: importBase64,
                    dedupColumns: dedup.isEmpty ? nil : dedup,
                    categoryRules: validRules.isEmpty ? nil : validRules,
                    autoCategorizeLocal: importAutoLocal
                )
            )
            lastImportSummary = res
            onImported(res)
            context.showToast(ToastItemModel(
                id: "sheets.smart.import",
                title: "Imported \(res.rowsImported) rows",
                description: "Skipped \(res.rowsSkippedDup) duplicates \u{00B7} Categorized \(res.totalCategorized)",
                tone: .success
            ))
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func loadSavedHttpRequests() async {
        guard let client = context.store.client else { return }
        loadingRequests = true
        defer { loadingRequests = false }
        guard let wsList = try? await client.send(HttpClientAPI.listWorkspaces()) else { return }
        var choices: [SavedHttpRequestChoice] = []
        for ws in wsList.workspaces {
            if let bundle = try? await client.send(HttpClientAPI.getWorkspaceBundle(id: ws.id)) {
                for req in bundle.requests {
                    choices.append(SavedHttpRequestChoice(
                        id: req.id,
                        label: "\(ws.name) / [\(req.method)] \(req.name)"
                    ))
                }
            }
        }
        savedRequests = choices
    }

    private func createHttpFeed() async {
        guard let client = context.store.client else {
            errorMessage = APIError.unauthorized.userMessage
            return
        }
        creatingFeed = true
        errorMessage = nil
        defer { creatingFeed = false }

        let dedup = parseCommaList(newFeedDedupCols)
        let validRules = newFeedRules.filter {
            !$0.pattern.trimmingCharacters(in: .whitespaces).isEmpty &&
            !$0.category.trimmingCharacters(in: .whitespaces).isEmpty
        }

        do {
            let created = try await client.send(
                SheetsDataAPI.createFeed(
                    workbookId: workbookId,
                    sheetName: newFeedSheetName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "Feed" : newFeedSheetName.trimmingCharacters(in: .whitespacesAndNewlines),
                    name: newFeedName.trimmingCharacters(in: .whitespacesAndNewlines),
                    kind: "http_request",
                    httpRequestId: selectedRequestId,
                    jsonPath: newFeedJsonPath.trimmingCharacters(in: .whitespacesAndNewlines),
                    dedupColumns: dedup.isEmpty ? nil : dedup,
                    categoryRules: validRules.isEmpty ? nil : validRules,
                    autoCategorizeLocal: newFeedAutoLocal
                )
            )
            feeds.append(created)
            newFeedName = ""
            newFeedJsonPath = ""
            newFeedDedupCols = ""
            newFeedRules = []
            context.showToast(ToastItemModel(
                id: "sheets.feed.create.\(created.id)",
                title: "Saved HTTP feed \"\(created.name)\"",
                tone: .success
            ))
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func runFeed(_ feed: SheetDataFeed) async {
        guard let client = context.store.client else { return }
        runningFeedId = feed.id
        errorMessage = nil
        defer { runningFeedId = nil }
        do {
            let res = try await client.send(SheetsDataAPI.runFeed(workbookId: workbookId, feedId: feed.id))
            if let idx = feeds.firstIndex(where: { $0.id == res.feed.id }) {
                feeds[idx] = res.feed
            }
            onImported(res.importResult)
            context.showToast(ToastItemModel(
                id: "sheets.feed.run.\(feed.id)",
                title: "Feed \"\(feed.name)\" synced",
                description: "Imported \(res.importResult.rowsImported) \u{00B7} Skipped \(res.importResult.rowsSkippedDup) dupes \u{00B7} Categorized \(res.importResult.totalCategorized)",
                tone: .success
            ))
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func deleteFeed(_ feed: SheetDataFeed) async {
        guard let client = context.store.client else { return }
        runningFeedId = feed.id
        errorMessage = nil
        defer { runningFeedId = nil }
        do {
            _ = try await client.send(SheetsDataAPI.deleteFeed(workbookId: workbookId, feedId: feed.id))
            feeds.removeAll { $0.id == feed.id }
            context.showToast(ToastItemModel(
                id: "sheets.feed.del.\(feed.id)",
                title: "Deleted feed \"\(feed.name)\"",
                tone: .neutral
            ))
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}

// MARK: - Category Rules Builder Subview

private struct CategoryRulesEditor: View {
    @Environment(\.vesperTheme) private var theme
    @Binding var rules: [SheetCategoryRule]

    private let matchModes = ["contains", "regex", "exact"]

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text("Category Rules (deterministic)")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                Spacer()
                Button {
                    rules.append(SheetCategoryRule(pattern: "", matchMode: "contains", category: ""))
                } label: {
                    Label("Add Rule", systemImage: "plus")
                }
                .buttonStyle(.vesper())
            }

            if !rules.isEmpty {
                VStack(spacing: 6) {
                    ForEach(rules.indices, id: \.self) { idx in
                        HStack(spacing: 6) {
                            TextField("Pattern (e.g. Whole Foods)", text: $rules[idx].pattern)
                                .textFieldStyle(.roundedBorder)

                            Picker("Mode", selection: $rules[idx].matchMode) {
                                ForEach(matchModes, id: \.self) { mode in
                                    Text(mode).tag(mode)
                                }
                            }
                            .labelsHidden()
                            .frame(width: 92)

                            TextField("Category (e.g. Groceries)", text: $rules[idx].category)
                                .textFieldStyle(.roundedBorder)

                            Button {
                                rules.remove(at: idx)
                            } label: {
                                Image(systemName: "minus.circle")
                                    .foregroundStyle(theme.palette.tertiaryText)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
            }
        }
    }
}

// MARK: - Timestamp Helper

enum SheetTimestampFormatter {
    static func short(_ iso: String) -> String {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        let date = formatter.date(from: iso) ?? ISO8601DateFormatter().date(from: iso)
        guard let date else { return iso }
        let out = RelativeDateTimeFormatter()
        out.unitsStyle = .abbreviated
        return out.localizedString(for: date, relativeTo: Date())
    }
}
