import AppKit
import SwiftUI
import VesperCore

/// Renders a GFM table segment in `KnowledgeEditorView` and `DocEditorScreen` using Chat's
/// `MarkdownTableCard` by default, flipping in-place into `MarkdownTableGridView` when the user
/// clicks **Edit**, double-clicks a cell, or jumps into a cell via `⌘F`.
struct KnowledgeTableSegmentView: View {
    @Environment(NativeScreenContext.self) private var context

    let table: MarkdownTableModel
    let segmentIndex: Int
    var workbookTitle: String = "Table from Knowledge"
    var readOnly: Bool = false
    var requestedFocusCell: TableCellCoordinate? = nil
    var findMatches: [DocumentFindMatch] = []
    var activeFindMatch: DocumentFindMatch? = nil

    let onEditCell: (Int, Int, String) -> Void
    let onNavigateTab: (TableCellCoordinate, Bool) -> TableCellCoordinate?
    let onAddRow: (Int?) -> Void
    let onRemoveRow: (Int) -> Void
    let onAddColumn: (Int?) -> Void
    let onRemoveColumn: (Int) -> Void
    let onCycleAlignment: (Int) -> Void
    let onResizeColumn: (Int, Double) -> Void
    let onToggleRawMode: (Bool) -> Void
    let onApplyRawMarkdown: (String) -> Bool
    let onFocusCell: (TableCellCoordinate) -> Void

    @State private var isEditing = false
    @State private var pendingFocusCell: TableCellCoordinate? = nil

    private var showGridEditor: Bool {
        !readOnly && (isEditing || table.isEditingRawMarkdown)
    }

    private var hasActiveFindMatch: Bool {
        guard let active = activeFindMatch else { return false }
        return active.isInTable && active.position.segmentIndex == segmentIndex
    }

    var body: some View {
        let parsed = table.parsedMarkdownTable()
        let refs = parsed.wikiRefs.sorted()
        let resolveRequest = API.resolveLinks(ref: refs)
        let linkStates = refs.isEmpty ? [:] : MarkdownView.linkStates(context.store.entry(resolveRequest).data)

        Group {
            if showGridEditor {
                MarkdownTableGridView(
                    table: table,
                    segmentIndex: segmentIndex,
                    requestedFocusCell: pendingFocusCell ?? requestedFocusCell,
                    findMatches: findMatches,
                    activeFindMatch: activeFindMatch,
                    onEditCell: onEditCell,
                    onNavigateTab: onNavigateTab,
                    onAddRow: onAddRow,
                    onRemoveRow: onRemoveRow,
                    onAddColumn: onAddColumn,
                    onRemoveColumn: onRemoveColumn,
                    onCycleAlignment: onCycleAlignment,
                    onResizeColumn: onResizeColumn,
                    onToggleRawMode: onToggleRawMode,
                    onApplyRawMarkdown: onApplyRawMarkdown,
                    onFocusCell: { coord in
                        pendingFocusCell = nil
                        onFocusCell(coord)
                    },
                    onDoneEditing: {
                        pendingFocusCell = nil
                        isEditing = false
                    }
                )
            } else {
                MarkdownTableCard(
                    table: parsed.table,
                    textStyle: .reading,
                    linkStates: linkStates,
                    onLink: handleLink,
                    onOpenInSheets: openInSheets,
                    onEdit: readOnly ? nil : {
                        pendingFocusCell = nil
                        isEditing = true
                    },
                    onDoubleClickCell: readOnly ? nil : { coord in
                        pendingFocusCell = coord
                        isEditing = true
                    },
                    findMatchCount: findMatches.count,
                    hasActiveFindMatch: hasActiveFindMatch
                )
            }
        }
        .task(id: refs) {
            if !refs.isEmpty {
                context.store.load(resolveRequest)
            }
        }
        .onChange(of: requestedFocusCell) { _, next in
            if let next, !readOnly {
                pendingFocusCell = next
                isEditing = true
            }
        }
    }

    // MARK: - Link & Sheets Actions

    private func handleLink(_ target: MarkdownLinkTarget, newTab: Bool) {
        switch target {
        case .path(let path):
            newTab ? context.openInNewTab(path) : context.navigate(path)
        case .external(let url):
            if url.scheme == "mailto" {
                NSWorkspace.shared.open(url)
            } else {
                context.openExternal(url.absoluteString)
            }
        case .ghost(let targetPath):
            createGhostPage(targetPath)
        case .copyCode, .toggleCode, .citation, .anchor, .footnote, .footnoteReference:
            break
        }
    }

    private func createGhostPage(_ targetPath: String) {
        Task {
            do {
                let page = try await context.store.mutate(
                    API.createWikiPage(body: API.NewWikiPage(bodyMd: "", path: targetPath)),
                    invalidating: QueryInvalidation(resources: ["wiki", "knowledge", "artifacts", "bootstrap", "inbox"])
                )
                let path = page.path ?? targetPath
                let encoded = path.components(separatedBy: "/").map(MarkdownSource.encodeURIComponent).joined(separator: "/")
                context.navigate("/wiki/\(encoded)?edit=1")
            } catch {
                context.showToast(ToastItemModel(
                    id: "knowledge.table.create.\(targetPath)",
                    title: "Couldn\u{2019}t create \u{201C}\(targetPath)\u{201D}",
                    description: (error as? APIError)?.userMessage,
                    tone: .error
                ))
            }
        }
    }

    private func openInSheets(_ markdownTable: MarkdownTable) {
        let invalidation = QueryInvalidation(
            resources: ["sheets", "knowledge", "artifacts"],
            prefixes: [["sheets"], ["knowledge"], ["artifacts"]]
        )
        let title = workbookTitle
        Task {
            do {
                let created = try await context.store.mutate(
                    SheetsAPI.createWorkbook(title: title),
                    invalidating: invalidation
                )
                let workbook = created.workbook
                _ = try await context.store.mutate(
                    SheetsAPI.importCSV(
                        id: workbook.id,
                        sheet: workbook.sheets.first?.name ?? "Sheet1",
                        csv: MarkdownTableExport.csv(markdownTable),
                        baseVersion: workbook.version
                    ),
                    invalidating: invalidation
                )
                context.navigate("/sheets/\(workbook.id)")
            } catch {
                context.showToast(ToastItemModel(
                    id: "knowledge.table.sheets",
                    title: "Couldn\u{2019}t open the table in Sheets",
                    description: (error as? APIError)?.userMessage,
                    tone: .error
                ))
            }
        }
    }
}
