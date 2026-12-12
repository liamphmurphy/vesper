import AppKit
import SwiftUI
import VesperCore

// MARK: - Full-Screen Knowledge Base View

/// Full-featured Knowledge Base screen supporting both a saved Base (`baseId`) and an ad-hoc
/// folder Base (`folderPath`, with one-click "Save as Base").
struct KnowledgeBaseView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Bindable var controller: KnowledgeShellController

    let baseId: String?
    let folderPath: String?

    @State private var savedBase: KnowledgeBase?
    @State private var result: KnowledgeBaseQueryResult?
    @State private var viewType: KnowledgeBaseViewType = .table
    @State private var groupBy: String = ""
    @State private var activeSort: KnowledgeBaseSort?
    @State private var quickFilter: String = ""
    @State private var isLoading = false
    @State private var loadError: String?
    @State private var showSaveSheet = false
    @State private var isSavingView = false

    private var effectiveTitle: String {
        if let saved = savedBase, !saved.name.isEmpty { return saved.name }
        if let name = result?.name, !name.isEmpty { return name }
        if let folderPath, !folderPath.isEmpty { return KnowledgeShellLogic.nameOf(folderPath) }
        return "All Notes"
    }

    private var effectiveFolder: String {
        if let saved = savedBase, !saved.folder.isEmpty { return saved.folder }
        if let specFolder = result?.spec.folder, !specFolder.isEmpty { return specFolder }
        return folderPath ?? ""
    }

    private var hasUnsavedViewChanges: Bool {
        guard let saved = savedBase else { return false }
        if saved.viewType != viewType { return true }
        let savedGroup = saved.spec.groupBy ?? ""
        if viewType == .board && !groupBy.isEmpty && groupBy != savedGroup { return true }
        let savedSort = saved.spec.sort?.first
        if activeSort != savedSort { return true }
        return false
    }

    var body: some View {
        let p = theme.palette
        VStack(spacing: 0) {
            toolbar
                .padding(.horizontal, 20)
                .padding(.vertical, 12)

            Divider().overlay(p.border)

            contentArea
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(p.background)
        .task(id: "\(baseId ?? "")|\(folderPath ?? "")") {
            await loadInitial()
        }
        .sheet(isPresented: $showSaveSheet) {
            KnowledgeBaseFormSheet(
                initialName: effectiveTitle == "All Notes" ? "All Notes Base" : "\(effectiveTitle) Base",
                initialFolder: effectiveFolder,
                initialViewType: viewType,
                initialGroupBy: groupBy,
                initialSpec: currentSpec()
            ) { created in
                showSaveSheet = false
                context.store.invalidate(KnowledgeBasesAPI.invalidation)
                _ = await context.store.refetch(KnowledgeShellController.basesRequest)
                controller.openBase(id: created.id, in: context)
            }
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
    }

    // MARK: - Toolbar

    private var toolbar: some View {
        let p = theme.palette
        let groupOptions = result.map(KnowledgeBaseLogic.groupByOptions(from:)) ?? ["audience", "folder"]
        let rowCount = result.map { KnowledgeBaseLogic.filterRows($0.rows, query: quickFilter).count } ?? 0

        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                HStack(spacing: 7) {
                    Image(systemName: viewType.sfSymbol)
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundStyle(p.accent)
                    Text(effectiveTitle)
                        .font(.system(size: theme.pointSize(.title), weight: .semibold))
                        .foregroundStyle(p.text)
                        .lineLimit(1)

                    if !effectiveFolder.isEmpty {
                        HStack(spacing: 4) {
                            Image(systemName: "folder")
                                .font(.system(size: 10))
                            Text(effectiveFolder)
                                .font(.system(size: theme.pointSize(.micro) + 1, weight: .medium))
                        }
                        .foregroundStyle(p.secondaryText)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 3)
                        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: Capsule())
                        .overlay(Capsule().stroke(p.border, lineWidth: 1))
                    }

                    if result != nil {
                        Text("\(rowCount)")
                            .font(.system(size: theme.pointSize(.micro) + 1, weight: .semibold))
                            .monospacedDigit()
                            .foregroundStyle(p.tertiaryText)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: Capsule())
                    }
                }

                Spacer(minLength: 8)

                Picker("View Mode", selection: $viewType) {
                    ForEach(KnowledgeBaseViewType.allCases, id: \.self) { mode in
                        Label(mode.label, systemImage: mode.sfSymbol).tag(mode)
                    }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .controlSize(.small)
                .frame(width: 210)
                .onChange(of: viewType) { _, next in
                    if next == .board {
                        let chosen = groupBy.isEmpty ? (groupOptions.first ?? "audience") : groupBy
                        if groupBy != chosen {
                            groupBy = chosen
                        }
                        Task { await requeryWithOverrides() }
                    }
                }

                if baseId == nil {
                    Button {
                        showSaveSheet = true
                    } label: {
                        Label("Save as Base", systemImage: "square.and.arrow.down")
                            .font(.system(size: theme.pointSize(.small), weight: .medium))
                    }
                    .buttonStyle(.vesper(.primary))
                } else if hasUnsavedViewChanges {
                    Button {
                        Task { await saveViewChanges() }
                    } label: {
                        Label(isSavingView ? "Saving\u{2026}" : "Save View", systemImage: "checkmark.circle")
                            .font(.system(size: theme.pointSize(.small), weight: .medium))
                    }
                    .buttonStyle(.vesper(.primary))
                    .disabled(isSavingView)
                } else {
                    Button {
                        controller.sheet = .newBase(folder: effectiveFolder)
                    } label: {
                        Label("New Base", systemImage: "plus")
                            .font(.system(size: theme.pointSize(.small), weight: .medium))
                    }
                    .buttonStyle(.vesper())
                }

                Button {
                    Task { await reload() }
                } label: {
                    Image(systemName: "arrow.clockwise")
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(p.secondaryText)
                        .frame(width: 26, height: 26)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border, lineWidth: 1))
                }
                .buttonStyle(.plain)
                .help("Refresh Base")
            }

            HStack(spacing: 10) {
                HStack(spacing: 6) {
                    Image(systemName: "magnifyingglass")
                        .font(.system(size: 11))
                        .foregroundStyle(p.tertiaryText)
                    TextField("Filter rows\u{2026}", text: $quickFilter)
                        .textFieldStyle(.plain)
                        .font(.system(size: theme.pointSize(.small)))
                    if !quickFilter.isEmpty {
                        Button {
                            quickFilter = ""
                        } label: {
                            Image(systemName: "xmark.circle.fill")
                                .font(.system(size: 11))
                                .foregroundStyle(p.tertiaryText)
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(.horizontal, 8)
                .frame(width: 240, height: 26)
                .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border, lineWidth: 1))

                if viewType == .board {
                    HStack(spacing: 6) {
                        Text("Group by")
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.tertiaryText)
                        Picker("Group by", selection: $groupBy) {
                            ForEach(groupOptions, id: \.self) { prop in
                                Text(prop.capitalized).tag(prop)
                            }
                        }
                        .labelsHidden()
                        .controlSize(.small)
                        .frame(maxWidth: 150)
                        .onChange(of: groupBy) { _, _ in
                            Task { await requeryWithOverrides() }
                        }
                    }
                }

                Spacer()

                if let desc = savedBase?.description, !desc.isEmpty {
                    Text(desc)
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.tertiaryText)
                        .lineLimit(1)
                }
            }
        }
    }

    // MARK: - Content Area

    @ViewBuilder
    private var contentArea: some View {
        let p = theme.palette
        if isLoading && result == nil {
            VStack(alignment: .leading, spacing: 10) {
                ForEach(0..<8, id: \.self) { _ in
                    SkeletonBar(height: 28)
                }
            }
            .padding(24)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        } else if let loadError, result == nil {
            VStack(spacing: 10) {
                Image(systemName: "exclamationmark.triangle")
                    .font(.system(size: 24))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                Text(loadError)
                    .font(.system(size: theme.pointSize(.body)))
                    .foregroundStyle(p.secondaryText)
                Button("Retry") {
                    Task { await reload() }
                }
                .buttonStyle(.vesper())
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if let result {
            KnowledgeBaseRendererView(
                result: result,
                viewType: viewType,
                groupBy: effectiveGroupBy(for: result),
                activeSort: activeSort,
                quickFilter: quickFilter,
                compact: false,
                onToggleSort: { key in
                    toggleSort(key: key)
                },
                onOpenRow: { row, newTab in
                    let href = KnowledgeShellLogic.pageHref(id: row.id, title: row.title)
                    if newTab {
                        context.openInNewTab(href)
                    } else {
                        context.navigate(href)
                    }
                },
                onEditCell: { rowId, key, newValue in
                    Task { await commitCellEdit(pageId: rowId, key: key, value: newValue) }
                },
                onMoveCard: { rowId, targetGroupKey in
                    Task { await commitCardMove(rowId: rowId, targetGroupKey: targetGroupKey) }
                }
            )
        } else {
            Text("No Base data loaded.")
                .font(.system(size: theme.pointSize(.body)))
                .foregroundStyle(p.tertiaryText)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    // MARK: - Data & Mutations

    private func effectiveGroupBy(for res: KnowledgeBaseQueryResult) -> String {
        if !groupBy.isEmpty { return groupBy }
        if let g = res.spec.groupBy, !g.isEmpty { return g }
        return KnowledgeBaseLogic.groupByOptions(from: res).first ?? "audience"
    }

    private func currentSpec() -> KnowledgeBaseSpec {
        var spec = result?.spec ?? savedBase?.spec ?? KnowledgeBaseSpec()
        if !effectiveFolder.isEmpty {
            spec.folder = effectiveFolder
        }
        spec.view = viewType
        if viewType == .board && !groupBy.isEmpty {
            spec.groupBy = groupBy
        }
        if let activeSort {
            spec.sort = [activeSort]
        }
        return spec
    }

    private func loadInitial() async {
        guard let client = context.store.client else {
            loadError = APIError.unauthorized.userMessage
            return
        }
        isLoading = true
        loadError = nil
        defer { isLoading = false }

        do {
            if let baseId, !baseId.isEmpty {
                async let baseFetch = KnowledgeBasesAPI.getBase(id: baseId, using: client)
                async let rowsFetch = KnowledgeBasesAPI.getBaseRows(id: baseId, using: client)
                let (fetchedBase, fetchedRows) = try await (baseFetch, rowsFetch)
                savedBase = fetchedBase
                result = fetchedRows
                viewType = fetchedBase.viewType
                groupBy = fetchedRows.spec.groupBy
                    ?? fetchedBase.spec.groupBy
                    ?? KnowledgeBaseLogic.groupByOptions(from: fetchedRows).first
                    ?? "audience"
                activeSort = fetchedRows.spec.sort?.first ?? fetchedBase.spec.sort?.first
                controller.publishChrome(for: context)
            } else {
                savedBase = nil
                let spec = KnowledgeBaseSpec(
                    folder: folderPath?.isEmpty == false ? folderPath : nil,
                    includeAgent: controller.viewMode == .agent ? true : nil,
                    view: viewType
                )
                let fetchedRows = try await KnowledgeBasesAPI.queryBase(spec: spec, using: client)
                result = fetchedRows
                viewType = fetchedRows.viewType
                groupBy = fetchedRows.spec.groupBy
                    ?? KnowledgeBaseLogic.groupByOptions(from: fetchedRows).first
                    ?? "audience"
                activeSort = fetchedRows.spec.sort?.first
            }
        } catch {
            loadError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func reload() async {
        if hasUnsavedViewChanges || baseId == nil {
            await requeryWithOverrides()
        } else {
            await loadInitial()
        }
    }

    private func requeryWithOverrides() async {
        guard let client = context.store.client else { return }
        isLoading = true
        loadError = nil
        defer { isLoading = false }
        do {
            let fetched = try await KnowledgeBasesAPI.queryBase(spec: currentSpec(), using: client)
            result = fetched
        } catch {
            context.showToast(ToastItemModel(
                id: "knowledge.base.query",
                title: "Couldn\u{2019}t refresh Base",
                description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                tone: .error
            ))
        }
    }

    private func toggleSort(key: String) {
        if let current = activeSort, current.field == key {
            let nextDir = current.dir.lowercased() == "asc" ? "desc" : "asc"
            activeSort = KnowledgeBaseSort(field: key, dir: nextDir)
        } else {
            activeSort = KnowledgeBaseSort(field: key, dir: "asc")
        }
    }

    private func saveViewChanges() async {
        guard let saved = savedBase else { return }
        isSavingView = true
        defer { isSavingView = false }
        let input = KnowledgeBaseInput(
            name: saved.name,
            description: saved.description.isEmpty ? nil : saved.description,
            folder: saved.folder.isEmpty ? nil : saved.folder,
            viewType: viewType,
            spec: currentSpec()
        )
        do {
            let savedId = saved.id
            let updated = try await context.store.runMutation(invalidating: KnowledgeBasesAPI.invalidation) {
                try await KnowledgeBasesAPI.updateBase(id: savedId, input, using: $0)
            }
            savedBase = updated
            _ = await context.store.refetch(KnowledgeShellController.basesRequest)
            context.showToast(ToastItemModel(
                id: "knowledge.base.save.\(saved.id)",
                title: "Saved view settings",
                tone: .success
            ))
        } catch {
            context.showToast(ToastItemModel(
                id: "knowledge.base.save.err",
                title: "Couldn\u{2019}t save view",
                description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                tone: .error
            ))
        }
    }

    private func commitCellEdit(pageId: String, key: String, value: KnowledgeBaseValue?) async {
        guard let previous = result else { return }
        // Optimistic update
        result = KnowledgeBaseLogic.applyCellUpdate(to: previous, pageId: pageId, key: key, value: value)

        let update: KnowledgeBaseCellUpdate
        if let value, value != .null {
            update = KnowledgeBaseCellUpdate(pageId: pageId, set: [key: value], unset: nil)
        } else {
            update = KnowledgeBaseCellUpdate(pageId: pageId, set: nil, unset: [key])
        }

        do {
            let resp = try await context.store.runMutation(invalidating: KnowledgeBasesAPI.invalidation) {
                try await KnowledgeBasesAPI.updateCells([update], using: $0)
            }
            if let serverRow = resp.updated.first, var current = result {
                if let idx = current.rows.firstIndex(where: { $0.id == serverRow.id }) {
                    current.rows[idx] = serverRow
                }
                for gIdx in current.groups.indices {
                    if let rIdx = current.groups[gIdx].rows.firstIndex(where: { $0.id == serverRow.id }) {
                        current.groups[gIdx].rows[rIdx] = serverRow
                    }
                }
                result = current
            }
        } catch {
            // Rollback on failure
            result = previous
            context.showToast(ToastItemModel(
                id: "knowledge.base.cell.err.\(pageId)",
                title: "Couldn\u{2019}t update \u{201C}\(key)\u{201D}",
                description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                tone: .error
            ))
        }
    }

    private func commitCardMove(rowId: String, targetGroupKey: String) async {
        guard let previous = result else { return }
        let field = effectiveGroupBy(for: previous)
        guard !field.isEmpty, field != "audience", field != "folder" else {
            context.showToast(ToastItemModel(
                id: "knowledge.base.move.readonly",
                title: "Can\u{2019}t drag between \(field) lanes",
                description: "Group by a frontmatter property (like status or stage) to drag cards between lanes.",
                tone: .neutral
            ))
            return
        }

        // Optimistic move
        result = KnowledgeBaseLogic.moveCard(in: previous, rowId: rowId, toGroupKey: targetGroupKey, groupByField: field)
        let update = KnowledgeBaseLogic.cellUpdateForMove(rowId: rowId, toGroupKey: targetGroupKey, groupByField: field)

        do {
            _ = try await context.store.runMutation(invalidating: KnowledgeBasesAPI.invalidation) {
                try await KnowledgeBasesAPI.updateCells([update], using: $0)
            }
        } catch {
            result = previous
            context.showToast(ToastItemModel(
                id: "knowledge.base.move.err.\(rowId)",
                title: "Couldn\u{2019}t move card",
                description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                tone: .error
            ))
        }
    }
}

// MARK: - Inline Markdown ```base Block View

/// Compact embedded Base card rendered inside `MarkdownView` for ```` ```base ```` fenced blocks.
struct InlineBaseBlockView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let rawSpec: String

    @State private var result: KnowledgeBaseQueryResult?
    @State private var viewType: KnowledgeBaseViewType = .table
    @State private var activeSort: KnowledgeBaseSort?
    @State private var isLoading = false
    @State private var loadError: String?

    var body: some View {
        let p = theme.palette
        let sunken = theme.swiftUIColor("surface-sunken", fallback: p.surface)

        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Image(systemName: viewType.sfSymbol)
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(p.accent)
                Text(result?.name?.isEmpty == false ? result!.name! : "Base")
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)

                if let result {
                    Text("\(result.total)")
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                        .monospacedDigit()
                        .foregroundStyle(p.tertiaryText)
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(p.surface, in: Capsule())
                }

                Spacer(minLength: 6)

                Picker("View", selection: $viewType) {
                    ForEach(KnowledgeBaseViewType.allCases, id: \.self) { mode in
                        Image(systemName: mode.sfSymbol).tag(mode)
                    }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .controlSize(.mini)
                .frame(width: 96)

                Button {
                    Task { await load() }
                } label: {
                    Image(systemName: "arrow.clockwise")
                        .font(.system(size: 10, weight: .medium))
                        .foregroundStyle(p.tertiaryText)
                }
                .buttonStyle(.plain)
                .help("Refresh Base")
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 7)
            .background(sunken)

            Rectangle()
                .fill(p.rowBorder)
                .frame(height: 1)

            if isLoading && result == nil {
                VStack(spacing: 6) {
                    ForEach(0..<3, id: \.self) { _ in SkeletonBar(height: 22) }
                }
                .padding(12)
            } else if let loadError, result == nil {
                HStack(spacing: 8) {
                    Image(systemName: "exclamationmark.triangle")
                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    Text(loadError)
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                    Spacer()
                    Button("Retry") { Task { await load() } }
                        .buttonStyle(.vesper())
                }
                .padding(12)
            } else if let result {
                KnowledgeBaseRendererView(
                    result: result,
                    viewType: viewType,
                    groupBy: result.spec.groupBy ?? KnowledgeBaseLogic.groupByOptions(from: result).first ?? "audience",
                    activeSort: activeSort,
                    quickFilter: "",
                    compact: true,
                    onToggleSort: { key in
                        if let cur = activeSort, cur.field == key {
                            activeSort = KnowledgeBaseSort(field: key, dir: cur.dir.lowercased() == "asc" ? "desc" : "asc")
                        } else {
                            activeSort = KnowledgeBaseSort(field: key, dir: "asc")
                        }
                    },
                    onOpenRow: { row, newTab in
                        let href = KnowledgeShellLogic.pageHref(id: row.id, title: row.title)
                        if newTab {
                            context.openInNewTab(href)
                        } else {
                            context.navigate(href)
                        }
                    },
                    onEditCell: { rowId, key, newValue in
                        Task { await commitCellEdit(pageId: rowId, key: key, value: newValue) }
                    },
                    onMoveCard: { rowId, targetGroupKey in
                        Task { await commitCardMove(rowId: rowId, targetGroupKey: targetGroupKey) }
                    }
                )
                .frame(maxHeight: 420)
            }
        }
        .background(p.background, in: RoundedRectangle(cornerRadius: 8))
        .clipShape(RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border, lineWidth: 1))
        .task(id: rawSpec) {
            await load()
        }
    }

    private func load() async {
        guard let client = context.store.client else {
            loadError = APIError.unauthorized.userMessage
            return
        }
        isLoading = true
        loadError = nil
        defer { isLoading = false }
        do {
            let fetched = try await KnowledgeBasesAPI.queryBase(raw: rawSpec, using: client)
            result = fetched
            viewType = fetched.viewType
            activeSort = fetched.spec.sort?.first
        } catch {
            loadError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func commitCellEdit(pageId: String, key: String, value: KnowledgeBaseValue?) async {
        guard let previous = result else { return }
        result = KnowledgeBaseLogic.applyCellUpdate(to: previous, pageId: pageId, key: key, value: value)
        let update = (value != nil && value != .null)
            ? KnowledgeBaseCellUpdate(pageId: pageId, set: [key: value!], unset: nil)
            : KnowledgeBaseCellUpdate(pageId: pageId, set: nil, unset: [key])
        do {
            _ = try await context.store.runMutation(invalidating: KnowledgeBasesAPI.invalidation) {
                try await KnowledgeBasesAPI.updateCells([update], using: $0)
            }
        } catch {
            result = previous
            context.showToast(ToastItemModel(
                id: "knowledge.inlinebase.cell.\(pageId)",
                title: "Couldn\u{2019}t update \u{201C}\(key)\u{201D}",
                description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                tone: .error
            ))
        }
    }

    private func commitCardMove(rowId: String, targetGroupKey: String) async {
        guard let previous = result else { return }
        let field = previous.spec.groupBy ?? KnowledgeBaseLogic.groupByOptions(from: previous).first ?? ""
        guard !field.isEmpty, field != "audience", field != "folder" else { return }
        result = KnowledgeBaseLogic.moveCard(in: previous, rowId: rowId, toGroupKey: targetGroupKey, groupByField: field)
        let update = KnowledgeBaseLogic.cellUpdateForMove(rowId: rowId, toGroupKey: targetGroupKey, groupByField: field)
        do {
            _ = try await context.store.runMutation(invalidating: KnowledgeBasesAPI.invalidation) {
                try await KnowledgeBasesAPI.updateCells([update], using: $0)
            }
        } catch {
            result = previous
            context.showToast(ToastItemModel(
                id: "knowledge.inlinebase.move.\(rowId)",
                title: "Couldn\u{2019}t move card",
                description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                tone: .error
            ))
        }
    }
}

// MARK: - Shared Base Renderer (Table / Board / Gallery)

private struct KnowledgeBaseRendererView: View {
    @Environment(\.vesperTheme) private var theme

    let result: KnowledgeBaseQueryResult
    let viewType: KnowledgeBaseViewType
    let groupBy: String
    let activeSort: KnowledgeBaseSort?
    let quickFilter: String
    let compact: Bool
    let onToggleSort: (String) -> Void
    let onOpenRow: (KnowledgeBaseRow, Bool) -> Void
    let onEditCell: (String, String, KnowledgeBaseValue?) -> Void
    let onMoveCard: (String, String) -> Void

    private var visibleColumns: [KnowledgeBaseColumn] {
        let cols = result.columns.filter { $0.hidden != true }
        if !cols.isEmpty { return cols }
        return [
            KnowledgeBaseColumn(key: "title", label: "Title", type: "text"),
            KnowledgeBaseColumn(key: "folder", label: "Folder", type: "text"),
            KnowledgeBaseColumn(key: "tags", label: "Tags", type: "tags"),
            KnowledgeBaseColumn(key: "word_count", label: "Words", type: "number"),
        ]
    }

    private var displayedRows: [KnowledgeBaseRow] {
        let filtered = KnowledgeBaseLogic.filterRows(result.rows, query: quickFilter)
        if let activeSort {
            return KnowledgeBaseLogic.sortRows(filtered, by: activeSort, columns: visibleColumns)
        }
        return filtered
    }

    private var displayedGroups: [KnowledgeBaseBoardGroup] {
        if !result.groups.isEmpty {
            return KnowledgeBaseLogic.filterGroups(result.groups, query: quickFilter)
        }
        // Fallback client-side grouping when switching a Table result to Board view locally
        let rows = displayedRows
        var bucketOrder: [String] = []
        var buckets: [String: [KnowledgeBaseRow]] = [:]
        for preset in result.spec.boardColumns ?? [] {
            let clean = preset.trimmingCharacters(in: .whitespacesAndNewlines)
            if !clean.isEmpty && buckets[clean] == nil {
                bucketOrder.append(clean)
                buckets[clean] = []
            }
        }
        let col = KnowledgeBaseColumn(key: groupBy, label: groupBy)
        for row in rows {
            let key = KnowledgeBaseLogic.formatValue(KnowledgeBaseLogic.cellValue(for: row, column: col))
                .trimmingCharacters(in: .whitespacesAndNewlines)
            if buckets[key] == nil {
                bucketOrder.append(key)
                buckets[key] = []
            }
            buckets[key, default: []].append(row)
        }
        return bucketOrder.map { key in
            let laneRows = buckets[key] ?? []
            return KnowledgeBaseBoardGroup(
                key: key,
                label: key.isEmpty ? "Uncategorized" : key,
                count: laneRows.count,
                rows: laneRows
            )
        }
    }

    var body: some View {
        switch viewType {
        case .table:
            KnowledgeBaseTableView(
                rows: displayedRows,
                allRows: result.rows,
                columns: visibleColumns,
                boardColumns: result.spec.boardColumns,
                activeSort: activeSort,
                compact: compact,
                onToggleSort: onToggleSort,
                onOpenRow: onOpenRow,
                onEditCell: onEditCell
            )
        case .board:
            KnowledgeBaseBoardView(
                groups: displayedGroups,
                groupBy: groupBy,
                columns: visibleColumns,
                compact: compact,
                onOpenRow: onOpenRow,
                onMoveCard: onMoveCard
            )
        case .gallery:
            KnowledgeBaseGalleryView(
                rows: displayedRows,
                columns: visibleColumns,
                compact: compact,
                onOpenRow: onOpenRow
            )
        }
    }
}

// MARK: - Table View with Inline Cell Editing

private struct KnowledgeBaseTableView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let rows: [KnowledgeBaseRow]
    let allRows: [KnowledgeBaseRow]
    let columns: [KnowledgeBaseColumn]
    let boardColumns: [String]?
    let activeSort: KnowledgeBaseSort?
    let compact: Bool
    let onToggleSort: (String) -> Void
    let onOpenRow: (KnowledgeBaseRow, Bool) -> Void
    let onEditCell: (String, String, KnowledgeBaseValue?) -> Void

    var body: some View {
        let p = theme.palette
        let sunken = theme.swiftUIColor("surface-sunken", fallback: p.surface)

        if rows.isEmpty {
            VStack(spacing: 6) {
                Image(systemName: "tablecells")
                    .font(.system(size: compact ? 18 : 26))
                    .foregroundStyle(p.tertiaryText)
                Text("No matching notes")
                    .font(.system(size: theme.pointSize(.body)))
                    .foregroundStyle(p.secondaryText)
            }
            .frame(maxWidth: .infinity, minHeight: compact ? 100 : 200)
        } else {
            ScrollView([.horizontal, .vertical], showsIndicators: true) {
                VStack(alignment: .leading, spacing: 0) {
                    // Header row
                    HStack(spacing: 0) {
                        ForEach(columns) { col in
                            columnHeader(col)
                                .frame(width: columnWidth(for: col), alignment: .leading)
                        }
                    }
                    .background(sunken)

                    Rectangle()
                        .fill(p.border)
                        .frame(height: 1)

                    // Data rows
                    LazyVStack(alignment: .leading, spacing: 0) {
                        ForEach(rows) { row in
                            HStack(spacing: 0) {
                                ForEach(columns) { col in
                                    KnowledgeBaseTableCell(
                                        row: row,
                                        column: col,
                                        selectOptions: col.type == "select"
                                            ? KnowledgeBaseLogic.selectOptions(for: col.key, in: allRows, boardColumns: boardColumns)
                                            : [],
                                        compact: compact,
                                        onOpenRow: {
                                            let newTab = context.currentEventModifiers.contains(.command)
                                            onOpenRow(row, newTab)
                                        },
                                        onEdit: { nextVal in
                                            onEditCell(row.id, col.key, nextVal)
                                        }
                                    )
                                    .frame(width: columnWidth(for: col), alignment: .leading)
                                }
                            }
                            .background(p.background)

                            Rectangle()
                                .fill(p.rowBorder)
                                .frame(height: 1)
                        }
                    }
                }
            }
        }
    }

    private func columnHeader(_ col: KnowledgeBaseColumn) -> some View {
        let p = theme.palette
        let isSorted = activeSort?.field == col.key
        let isDesc = activeSort?.dir.lowercased() == "desc"

        return Button {
            onToggleSort(col.key)
        } label: {
            HStack(spacing: 4) {
                Text(col.label)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(isSorted ? p.text : p.secondaryText)
                    .lineLimit(1)
                if isSorted {
                    Image(systemName: isDesc ? "chevron.down" : "chevron.up")
                        .font(.system(size: 9, weight: .bold))
                        .foregroundStyle(p.accent)
                }
                Spacer(minLength: 4)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, compact ? 6 : 8)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    private func columnWidth(for col: KnowledgeBaseColumn) -> CGFloat {
        if let w = col.width, w > 40 { return CGFloat(w) }
        switch col.key {
        case "title": return compact ? 200 : 260
        case "summary": return 240
        case "tags": return 180
        case "word_count", "pending", "unresolved": return 96
        case "target_pct": return 130
        default:
            switch col.type {
            case "checkbox": return 80
            case "number": return 100
            case "date": return 120
            case "tags": return 170
            default: return 150
            }
        }
    }
}

private struct KnowledgeBaseTableCell: View {
    @Environment(\.vesperTheme) private var theme

    let row: KnowledgeBaseRow
    let column: KnowledgeBaseColumn
    let selectOptions: [String]
    let compact: Bool
    let onOpenRow: () -> Void
    let onEdit: (KnowledgeBaseValue?) -> Void

    @State private var showEditor = false
    @State private var draftText = ""
    @State private var isHovered = false

    private var value: KnowledgeBaseValue? {
        KnowledgeBaseLogic.cellValue(for: row, column: column)
    }

    private var editable: Bool {
        KnowledgeBaseLogic.isEditableColumn(column)
    }

    var body: some View {
        let p = theme.palette
        let vPad: CGFloat = compact ? 6 : 8

        Group {
            if column.key == "title" {
                Button(action: onOpenRow) {
                    HStack(spacing: 6) {
                        Image(systemName: "doc.text")
                            .font(.system(size: 11))
                            .foregroundStyle(p.accent)
                        Text(row.title.isEmpty ? "Untitled" : row.title)
                            .font(.system(size: theme.pointSize(.small), weight: .medium))
                            .foregroundStyle(p.text)
                            .lineLimit(1)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            } else if column.key == "target_pct" || (column.type == "computed" && KnowledgeBaseLogic.targetPercentage(for: row, columnKey: column.key) != nil) {
                progressCell
            } else if column.type == "checkbox" || isBoolValue {
                checkboxCell
            } else if column.type == "tags" || column.key == "tags" {
                tagsCell
            } else if column.type == "select" {
                selectCell
            } else if column.key == "word_count" {
                Text(row.wordCount > 0 ? KnowledgeShellLogic.formatWordCount(row.wordCount) : "\u{2014}")
                    .font(.system(size: theme.pointSize(.small)))
                    .monospacedDigit()
                    .foregroundStyle(p.secondaryText)
            } else {
                genericEditableCell
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, vPad)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(isHovered && editable ? p.hover.opacity(0.6) : .clear)
        .onHover { isHovered = $0 }
    }

    private var isBoolValue: Bool {
        if case .bool = value { return true }
        return false
    }

    private var progressCell: some View {
        let p = theme.palette
        let pct = KnowledgeBaseLogic.targetPercentage(for: row, columnKey: column.key) ?? 0
        return HStack(spacing: 6) {
            GeometryReader { geo in
                ZStack(alignment: .leading) {
                    Capsule()
                        .fill(theme.swiftUIColor("surface-sunken", fallback: p.surface))
                    Capsule()
                        .fill(pct >= 100 ? theme.swiftUIColor("pill-done-fg", fallback: .green) : p.accent)
                        .frame(width: max(0, geo.size.width * CGFloat(pct / 100.0)))
                }
            }
            .frame(height: 6)
            Text("\(Int(pct.rounded()))%")
                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                .monospacedDigit()
                .foregroundStyle(p.secondaryText)
                .frame(width: 32, alignment: .trailing)
        }
    }

    private var checkboxCell: some View {
        let p = theme.palette
        let checked = KnowledgeBaseLogic.boolValue(value)
        return Button {
            guard editable else { return }
            onEdit(.bool(!checked))
        } label: {
            Image(systemName: checked ? "checkmark.square.fill" : "square")
                .font(.system(size: 13))
                .foregroundStyle(checked ? p.accent : p.tertiaryText)
        }
        .buttonStyle(.plain)
        .disabled(!editable)
    }

    private var tagsCell: some View {
        let p = theme.palette
        let tags = KnowledgeBaseLogic.tagValues(value)
        return Button {
            guard editable else { return }
            draftText = tags.joined(separator: ", ")
            showEditor = true
        } label: {
            HStack(spacing: 4) {
                if tags.isEmpty {
                    Text(editable ? "+" : "\u{2014}")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.tertiaryText)
                } else {
                    ForEach(tags.prefix(3), id: \.self) { tag in
                        Text("#\(tag)")
                            .font(.system(size: theme.pointSize(.micro), weight: .medium))
                            .foregroundStyle(p.accent)
                            .padding(.horizontal, 5)
                            .padding(.vertical, 1)
                            .background(theme.swiftUIColor("accent-soft", fallback: p.selected), in: Capsule())
                            .lineLimit(1)
                    }
                    if tags.count > 3 {
                        Text("+\(tags.count - 3)")
                            .font(.system(size: theme.pointSize(.micro)))
                            .foregroundStyle(p.tertiaryText)
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .popover(isPresented: $showEditor, arrowEdge: .bottom) {
            inlineEditPopover(title: "Edit \(column.label)", placeholder: "tag1, tag2")
        }
    }

    private var selectCell: some View {
        let p = theme.palette
        let current = KnowledgeBaseLogic.formatValue(value)
        return Button {
            guard editable else { return }
            draftText = current
            showEditor = true
        } label: {
            Group {
                if current.isEmpty {
                    Text("\u{2014}")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.tertiaryText)
                } else {
                    Text(current)
                        .font(.system(size: theme.pointSize(.micro) + 1, weight: .medium))
                        .foregroundStyle(p.text)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 2)
                        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: Capsule())
                        .overlay(Capsule().stroke(p.border, lineWidth: 1))
                        .lineLimit(1)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .popover(isPresented: $showEditor, arrowEdge: .bottom) {
            selectEditPopover(current: current)
        }
    }

    private var genericEditableCell: some View {
        let p = theme.palette
        let text = KnowledgeBaseLogic.formatValue(value)
        return Button {
            guard editable else { return }
            draftText = text
            showEditor = true
        } label: {
            Text(text.isEmpty ? "\u{2014}" : text)
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(text.isEmpty ? p.tertiaryText : p.text)
                .lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!editable)
        .popover(isPresented: $showEditor, arrowEdge: .bottom) {
            inlineEditPopover(title: "Edit \(column.label)", placeholder: column.label)
        }
    }

    private func inlineEditPopover(title: String, placeholder: String) -> some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 8) {
            Text(title)
                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                .foregroundStyle(p.text)
            TextField(placeholder, text: $draftText)
                .textFieldStyle(.roundedBorder)
                .frame(width: 220)
                .onSubmit {
                    commitDraft()
                }
            HStack {
                Button("Clear") {
                    showEditor = false
                    onEdit(nil)
                }
                .buttonStyle(.plain)
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(p.tertiaryText)
                Spacer()
                Button("Save") {
                    commitDraft()
                }
                .buttonStyle(.vesper(.primary))
            }
        }
        .padding(12)
    }

    private func selectEditPopover(current: String) -> some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 8) {
            Text("Set \(column.label)")
                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                .foregroundStyle(p.text)

            if !selectOptions.isEmpty {
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(selectOptions, id: \.self) { opt in
                        Button {
                            showEditor = false
                            onEdit(.string(opt))
                        } label: {
                            HStack {
                                Text(opt)
                                    .font(.system(size: theme.pointSize(.small)))
                                    .foregroundStyle(p.text)
                                Spacer()
                                if opt == current {
                                    Image(systemName: "checkmark")
                                        .font(.system(size: 10, weight: .semibold))
                                        .foregroundStyle(p.accent)
                                }
                            }
                            .padding(.horizontal, 8)
                            .padding(.vertical, 5)
                            .background(opt == current ? p.selected : .clear, in: RoundedRectangle(cornerRadius: 5))
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                    }
                }
                Divider()
            }

            HStack(spacing: 6) {
                TextField("Custom value\u{2026}", text: $draftText)
                    .textFieldStyle(.roundedBorder)
                    .frame(width: 150)
                    .onSubmit { commitDraft() }
                Button("Set") { commitDraft() }
                    .buttonStyle(.vesper(.primary))
            }

            if !current.isEmpty {
                Button("Clear value") {
                    showEditor = false
                    onEdit(nil)
                }
                .buttonStyle(.plain)
                .font(.system(size: theme.pointSize(.micro) + 1))
                .foregroundStyle(p.tertiaryText)
            }
        }
        .padding(12)
        .frame(minWidth: 220)
    }

    private func commitDraft() {
        showEditor = false
        let parsed = KnowledgeBaseLogic.parseEditValue(draftText, columnType: column.type)
        onEdit(parsed)
    }
}

// MARK: - Kanban Board View with Drag-and-Drop

private struct KnowledgeBaseBoardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let groups: [KnowledgeBaseBoardGroup]
    let groupBy: String
    let columns: [KnowledgeBaseColumn]
    let compact: Bool
    let onOpenRow: (KnowledgeBaseRow, Bool) -> Void
    let onMoveCard: (String, String) -> Void

    @State private var targetedGroupKey: String?

    var body: some View {
        let p = theme.palette
        if groups.isEmpty {
            VStack(spacing: 6) {
                Image(systemName: "rectangle.split.3x1")
                    .font(.system(size: compact ? 18 : 26))
                    .foregroundStyle(p.tertiaryText)
                Text("No groups to display")
                    .font(.system(size: theme.pointSize(.body)))
                    .foregroundStyle(p.secondaryText)
            }
            .frame(maxWidth: .infinity, minHeight: compact ? 120 : 200)
        } else {
            ScrollView(.horizontal, showsIndicators: true) {
                HStack(alignment: .top, spacing: 12) {
                    ForEach(groups) { group in
                        kanbanLane(group)
                    }
                }
                .padding(compact ? 12 : 20)
            }
        }
    }

    private func kanbanLane(_ group: KnowledgeBaseBoardGroup) -> some View {
        let p = theme.palette
        let sunken = theme.swiftUIColor("surface-sunken", fallback: p.surface)
        let isTargeted = targetedGroupKey == group.key

        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                Text(group.label)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                Text("\(group.rows.count)")
                    .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                    .monospacedDigit()
                    .foregroundStyle(p.tertiaryText)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 1)
                    .background(p.surface, in: Capsule())
                Spacer()
            }
            .padding(.horizontal, 4)

            ScrollView(.vertical, showsIndicators: false) {
                LazyVStack(alignment: .leading, spacing: 8) {
                    ForEach(group.rows) { row in
                        kanbanCard(row)
                    }
                    if group.rows.isEmpty {
                        Text("Drop card here")
                            .font(.system(size: theme.pointSize(.micro) + 1))
                            .foregroundStyle(p.tertiaryText)
                            .frame(maxWidth: .infinity, minHeight: 54)
                            .overlay(
                                RoundedRectangle(cornerRadius: 7)
                                    .strokeBorder(style: StrokeStyle(lineWidth: 1, dash: [4, 3]))
                                    .foregroundStyle(isTargeted ? p.accent : p.border)
                            )
                    }
                }
            }
        }
        .padding(10)
        .frame(width: compact ? 230 : 268)
        .frame(minHeight: compact ? 180 : 320, maxHeight: .infinity, alignment: .top)
        .background(isTargeted ? theme.swiftUIColor("accent-soft", fallback: p.selected).opacity(0.45) : sunken, in: RoundedRectangle(cornerRadius: 10))
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .stroke(isTargeted ? p.accent : p.border, lineWidth: isTargeted ? 1.5 : 1)
        )
        .dropDestination(for: String.self) { items, _ in
            guard let rowId = items.first, !rowId.isEmpty else { return false }
            onMoveCard(rowId, group.key)
            return true
        } isTargeted: { targeted in
            targetedGroupKey = targeted ? group.key : (targetedGroupKey == group.key ? nil : targetedGroupKey)
        }
    }

    private func kanbanCard(_ row: KnowledgeBaseRow) -> some View {
        let p = theme.palette
        let chipProps: [(String, String)] = row.properties
            .filter { $0.key != groupBy && $0.key != "tags" && $0.key != "zettel_id" }
            .sorted { $0.key < $1.key }
            .prefix(3)
            .compactMap { key, val in
                let formatted = KnowledgeBaseLogic.formatValue(val)
                return formatted.isEmpty ? nil : (key, formatted)
            }

        return Button {
            let newTab = context.currentEventModifiers.contains(.command)
            onOpenRow(row, newTab)
        } label: {
            VStack(alignment: .leading, spacing: 6) {
                Text(row.title.isEmpty ? "Untitled" : row.title)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(2)
                    .multilineTextAlignment(.leading)

                if !chipProps.isEmpty {
                    FlowLayout(spacing: 4) {
                        ForEach(chipProps, id: \.0) { key, val in
                            Text("\(key): \(val)")
                                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                                .foregroundStyle(p.secondaryText)
                                .padding(.horizontal, 6)
                                .padding(.vertical, 2)
                                .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: Capsule())
                                .lineLimit(1)
                        }
                    }
                }

                HStack(spacing: 6) {
                    if let firstTag = row.tags.first {
                        Text("#\(firstTag)")
                            .font(.system(size: theme.pointSize(.micro), weight: .medium))
                            .foregroundStyle(p.accent)
                            .lineLimit(1)
                    }
                    Spacer()
                    if row.wordCount > 0 {
                        Text("\(KnowledgeShellLogic.formatWordCount(row.wordCount)) words")
                            .font(.system(size: theme.pointSize(.micro)))
                            .monospacedDigit()
                            .foregroundStyle(p.tertiaryText)
                    }
                }
            }
            .padding(10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .draggable(row.id)
    }
}

// MARK: - Card Gallery View

private struct KnowledgeBaseGalleryView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let rows: [KnowledgeBaseRow]
    let columns: [KnowledgeBaseColumn]
    let compact: Bool
    let onOpenRow: (KnowledgeBaseRow, Bool) -> Void

    private var gridColumns: [GridItem] {
        [GridItem(.adaptive(minimum: compact ? 190 : 230, maximum: 320), spacing: 14)]
    }

    var body: some View {
        let p = theme.palette
        if rows.isEmpty {
            VStack(spacing: 6) {
                Image(systemName: "square.grid.2x2")
                    .font(.system(size: compact ? 18 : 26))
                    .foregroundStyle(p.tertiaryText)
                Text("No matching notes")
                    .font(.system(size: theme.pointSize(.body)))
                    .foregroundStyle(p.secondaryText)
            }
            .frame(maxWidth: .infinity, minHeight: compact ? 120 : 200)
        } else {
            ScrollView {
                LazyVGrid(columns: gridColumns, spacing: 14) {
                    ForEach(rows) { row in
                        galleryCard(row)
                    }
                }
                .padding(compact ? 12 : 20)
            }
        }
    }

    private func galleryCard(_ row: KnowledgeBaseRow) -> some View {
        let p = theme.palette
        return Button {
            let newTab = context.currentEventModifiers.contains(.command)
            onOpenRow(row, newTab)
        } label: {
            VStack(alignment: .leading, spacing: 0) {
                KnowledgeBaseCoverImage(title: row.title, coverUrl: row.coverUrl)
                    .frame(height: compact ? 96 : 124)
                    .clipped()

                VStack(alignment: .leading, spacing: 6) {
                    Text(row.title.isEmpty ? "Untitled" : row.title)
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                        .lineLimit(1)

                    if !row.summary.isEmpty {
                        Text(row.summary)
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.secondaryText)
                            .lineLimit(2)
                            .multilineTextAlignment(.leading)
                    }

                    if !row.tags.isEmpty {
                        FlowLayout(spacing: 4) {
                            ForEach(row.tags.prefix(3), id: \.self) { tag in
                                Text("#\(tag)")
                                    .font(.system(size: theme.pointSize(.micro), weight: .medium))
                                    .foregroundStyle(p.accent)
                                    .padding(.horizontal, 5)
                                    .padding(.vertical, 1)
                                    .background(theme.swiftUIColor("accent-soft", fallback: p.selected), in: Capsule())
                            }
                        }
                    }

                    Spacer(minLength: 2)

                    HStack {
                        if !row.folder.isEmpty {
                            Text(row.folder)
                                .font(.system(size: theme.pointSize(.micro)))
                                .foregroundStyle(p.tertiaryText)
                                .lineLimit(1)
                        }
                        Spacer()
                        if row.wordCount > 0 {
                            Text("\(KnowledgeShellLogic.formatWordCount(row.wordCount)) words")
                                .font(.system(size: theme.pointSize(.micro)))
                                .monospacedDigit()
                                .foregroundStyle(p.tertiaryText)
                        }
                    }
                }
                .padding(11)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
            .clipShape(RoundedRectangle(cornerRadius: 10))
            .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

/// Authenticated cover image loader with a clean monogram fallback when `coverUrl == nil`.
private struct KnowledgeBaseCoverImage: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let title: String
    let coverUrl: String?

    @State private var image: NSImage?

    var body: some View {
        let p = theme.palette
        ZStack {
            if let image {
                Image(nsImage: image)
                    .resizable()
                    .scaledToFill()
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                LinearGradient(
                    colors: [
                        theme.swiftUIColor("accent-soft", fallback: p.selected),
                        theme.swiftUIColor("surface-sunken", fallback: p.surface),
                    ],
                    startPoint: .topLeading,
                    endPoint: .bottomTrailing
                )
                Text(monogram)
                    .font(.system(size: 28, weight: .bold, design: .rounded))
                    .foregroundStyle(p.accent.opacity(0.65))
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .task(id: coverUrl) {
            image = nil
            guard let source = coverUrl, !source.isEmpty else { return }
            if let data = await fetchImageData(source), let loaded = NSImage(data: data) {
                image = loaded
            }
        }
    }

    private var monogram: String {
        let trimmed = title.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let first = trimmed.first else { return "B" }
        return String(first).uppercased()
    }

    private func fetchImageData(_ source: String) async -> Data? {
        let client = context.store.client
        if source.hasPrefix("/api/v1/"), let client {
            return try? await client.request("GET", source, timeout: 30)
        }
        let url: URL?
        if source.hasPrefix("/") && !source.hasPrefix("//") {
            url = client.flatMap { URL(string: source, relativeTo: $0.baseURL) }
        } else {
            url = URL(string: source).flatMap { ($0.scheme == "https" || $0.scheme == "http") ? $0 : nil }
        }
        guard let url else { return nil }
        return try? await URLSession.shared.data(from: url).0
    }
}

// MARK: - Create / Save Base Sheet

struct KnowledgeBaseFormSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let initialName: String
    let initialFolder: String
    let initialViewType: KnowledgeBaseViewType
    let initialGroupBy: String
    let initialSpec: KnowledgeBaseSpec?
    let onCreated: @MainActor (KnowledgeBase) async -> Void

    @State private var name: String = ""
    @State private var description: String = ""
    @State private var folder: String = ""
    @State private var viewType: KnowledgeBaseViewType = .table
    @State private var groupBy: String = ""
    @State private var isSubmitting = false
    @State private var errorMessage: String?

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 14) {
            Text("New Knowledge Base")
                .font(.system(size: theme.pointSize(.title), weight: .semibold))
                .foregroundStyle(p.text)

            VStack(alignment: .leading, spacing: 6) {
                Text("Name")
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.secondaryText)
                TextField("e.g. Reading List, Sprint Board\u{2026}", text: $name)
                    .textFieldStyle(.roundedBorder)
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Folder (optional)")
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.secondaryText)
                TextField("Leave blank for all notes", text: $folder)
                    .textFieldStyle(.roundedBorder)
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Default View")
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.secondaryText)
                Picker("View", selection: $viewType) {
                    ForEach(KnowledgeBaseViewType.allCases, id: \.self) { mode in
                        Label(mode.label, systemImage: mode.sfSymbol).tag(mode)
                    }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
            }

            if viewType == .board {
                VStack(alignment: .leading, spacing: 6) {
                    Text("Group By Property")
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                        .foregroundStyle(p.secondaryText)
                    TextField("e.g. status", text: $groupBy)
                        .textFieldStyle(.roundedBorder)
                }
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Description (optional)")
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.secondaryText)
                TextField("Short note about this view", text: $description)
                    .textFieldStyle(.roundedBorder)
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack {
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper())
                Button(isSubmitting ? "Creating\u{2026}" : "Create Base") {
                    Task { await submit() }
                }
                .buttonStyle(.vesper(.primary))
                .disabled(isSubmitting || name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(20)
        .frame(width: 400)
        .onAppear {
            name = initialName
            folder = initialFolder
            viewType = initialViewType
            groupBy = initialGroupBy
        }
    }

    private func submit() async {
        let trimmedName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedName.isEmpty else { return }
        isSubmitting = true
        errorMessage = nil
        defer { isSubmitting = false }

        let cleanFolder = KnowledgeShellLogic.normalizeFolderPath(folder)
        var spec = initialSpec ?? KnowledgeBaseSpec()
        spec.folder = cleanFolder.isEmpty ? nil : cleanFolder
        spec.view = viewType
        let trimmedGroup = groupBy.trimmingCharacters(in: .whitespacesAndNewlines)
        if viewType == .board && !trimmedGroup.isEmpty {
            spec.groupBy = trimmedGroup
        }

        let input = KnowledgeBaseInput(
            name: trimmedName,
            description: description.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : description.trimmingCharacters(in: .whitespacesAndNewlines),
            folder: cleanFolder.isEmpty ? nil : cleanFolder,
            viewType: viewType,
            spec: spec
        )
        do {
            let created = try await context.store.runMutation(invalidating: KnowledgeBasesAPI.invalidation) {
                try await KnowledgeBasesAPI.createBase(input, using: $0)
            }
            await onCreated(created)
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}
