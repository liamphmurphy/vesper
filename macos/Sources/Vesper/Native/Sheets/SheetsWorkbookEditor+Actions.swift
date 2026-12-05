import AppKit
import SwiftUI
import UniformTypeIdentifiers
import VesperCore

extension SheetsWorkbookEditorView {
    // MARK: Native Shell Commands

    func handleCommand(_ command: NativeCommand) {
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
                context.openInNewTab("/knowledge?kind=sheet")
            } else {
                context.navigate("/knowledge?kind=sheet")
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

    // MARK: Selection & Editing Helpers

    func selectCell(_ ref: String) {
        if let editing = editingCellRef, editing != ref {
            commitInlineEdit(ref: editing)
        }
        selectedCell = ref
        formulaInput = activeSheet?.cells[ref]?.raw ?? ""
        livePreview = nil
    }

    func beginInlineEdit(ref: String) {
        selectCell(ref)
        inlineInput = activeSheet?.cells[ref]?.raw ?? ""
        editingCellRef = ref
        inlineFieldFocused = true
    }

    func switchToSheet(index: Int) {
        editingCellRef = nil
        activeSheetIndex = index
        selectedCell = "A1"
        formulaInput = activeSheet?.cells["A1"]?.raw ?? ""
        livePreview = nil
    }

    func commitFormulaBar() {
        let value = formulaInput
        editingCellRef = nil
        Task { await commitCellValue(ref: selectedCell, raw: value, advanceDown: false) }
    }

    func commitInlineEdit(ref: String) {
        let value = inlineInput
        editingCellRef = nil
        formulaInput = value
        Task { await commitCellValue(ref: ref, raw: value, advanceDown: true) }
    }

    func scheduleLiveFormulaPreview(_ text: String) {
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

    func loadWorkbook() async {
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

    func applyFormatKind(_ kind: String) {
        var next = selectedRawCell?.format ?? SheetCellFormat()
        next.kind = kind == "auto" ? nil : kind
        if kind == "currency" && (next.currency ?? "").isEmpty {
            next.currency = "USD"
        }
        Task { await applyCellFormat(next) }
    }

    func toggleBoldFormat() {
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

    func addSheet(name: String) async {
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

    func importCSV(sheetName: String, csv: String) async {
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

    func updateWorkbookMeta(title: String, description: String) async {
        guard let client = context.store.client else { return }
        saving = true
        defer { saving = false }
        do {
            let updated = try await client.send(
                SheetsAPI.updateWorkbookMeta(id: workbookId, title: title, description: description)
            )
            detail = updated
            context.store.invalidate(KnowledgeAPI.invalidation)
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

    func applyProposal(_ proposal: SheetProposal) async {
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
            context.store.invalidate(KnowledgeAPI.invalidation)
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

    func rejectProposal(_ proposal: SheetProposal) async {
        guard let client = context.store.client else { return }
        busyProposalId = proposal.id
        defer { busyProposalId = nil }
        do {
            _ = try await client.send(
                SheetsAPI.rejectProposal(workbookId: workbookId, proposalId: proposal.id)
            )
            detail?.proposals.removeAll { $0.id == proposal.id }
            expandedProposalIds.remove(proposal.id)
            context.store.invalidate(KnowledgeAPI.invalidation)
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

    func deleteWorkbook() async {
        guard let client = context.store.client else { return }
        do {
            _ = try await client.send(SheetsAPI.deleteWorkbook(id: workbookId))
            context.store.invalidate(KnowledgeAPI.invalidation)
            onRefreshWorkbooks()
            context.showToast(ToastItemModel(id: "sheets.delete", title: "Workbook deleted", tone: .success))
            context.navigate("/knowledge?kind=sheet")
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

    func loadDataLayer() async {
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

    func syncActiveBaseBinding(_ binding: SheetBaseBinding) async {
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

    func refreshAllEvaluatedCharts() async {
        guard context.store.client != nil else { return }
        for chart in charts {
            await refreshEvaluatedChart(chartId: chart.id)
        }
    }

    func refreshEvaluatedChart(chartId: String) async {
        guard let client = context.store.client else { return }
        if let evaluated = try? await client.send(
            SheetsDataAPI.evaluateChart(workbookId: workbookId, chartId: chartId)
        ) {
            evaluatedCharts[chartId] = evaluated
        }
    }

    func deleteChart(_ chart: SheetChartRecord) async {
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
