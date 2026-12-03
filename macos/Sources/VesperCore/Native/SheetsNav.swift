import Foundation

/// Pure `NavModel` builder and `NativeCommand` parser for Native Sheets (`/sheets` and `/sheets/:id`).
public enum SheetsNav: Sendable {
    public static let navId = "sheets"
    public static let searchId = "sheets.search"
    public static let newWorkbookActionId = "sheets.new_workbook"
    public static let refreshActionId = "sheets.refresh"
    public static let addSheetActionId = "sheets.add_sheet"
    public static let importCSVActionId = "sheets.import_csv"
    public static let exportCSVActionId = "sheets.export_csv"
    public static let openNewTabMenuId = "sheets.open_new_tab"
    public static let deleteWorkbookMenuId = "sheets.delete_workbook"

    public static let hubItemId = "sheets.hub"
    public static let workbookPrefix = "wb:"
    public static let sheetPrefix = "sheet:"
    public static let proposalPrefix = "proposal:"

    public enum Action: Sendable, Equatable {
        case newWorkbook
        case refresh
        case addSheet
        case importCSV
        case exportCSV
        case search(String)
        case openHub(newTab: Bool)
        case openWorkbook(id: String, newTab: Bool)
        case deleteWorkbook(id: String)
        case selectSheet(index: Int)
        case focusProposal(id: String)
    }

    public static func navModel(
        workbooks: [SheetWorkbookSummary],
        search: String = "",
        activeWorkbook: SheetWorkbook? = nil,
        activeSheetIndex: Int = 0,
        pendingProposals: [SheetProposal] = [],
        loading: Bool = false
    ) -> NavModel {
        let trimmed = search.trimmingCharacters(in: .whitespacesAndNewlines)
        let needle = trimmed.lowercased()
        let filteredWorkbooks = needle.isEmpty ? workbooks : workbooks.filter { wb in
            wb.title.lowercased().contains(needle)
                || wb.description.lowercased().contains(needle)
                || wb.sheetNames.contains { $0.lowercased().contains(needle) }
        }

        var sections: [NavSection] = []

        if let wb = activeWorkbook {
            let sheetItems: [NavItem] = wb.sheets.enumerated().map { idx, sheet in
                NavItem(
                    id: "\(sheetPrefix)\(idx)",
                    title: sheet.name.isEmpty ? "Sheet \(idx + 1)" : sheet.name,
                    icon: "table",
                    trailing: sheet.cells.isEmpty ? nil : "\(sheet.cells.count)"
                )
            }
            sections.append(
                NavSection(
                    id: "workbook-sheets",
                    title: "Sheets",
                    items: sheetItems,
                    actions: [
                        NavAction(id: importCSVActionId, label: "Import CSV", icon: "download"),
                        NavAction(id: exportCSVActionId, label: "Export CSV", icon: "upload"),
                        NavAction(id: addSheetActionId, label: "Add Sheet", icon: "plus", accent: true),
                    ],
                    badge: sheetItems.isEmpty ? nil : NavBadge(text: "\(sheetItems.count)")
                )
            )

            if !pendingProposals.isEmpty {
                sections.append(
                    NavSection(
                        id: "proposals",
                        title: "Pending Proposals",
                        items: pendingProposals.map { prop in
                            let changes = prop.diff.count
                            return NavItem(
                                id: "\(proposalPrefix)\(prop.id)",
                                title: prop.summary.isEmpty ? "Proposed Edit" : prop.summary,
                                subtitle: "\(changes) cell change\(changes == 1 ? "" : "s")",
                                icon: "sparkles",
                                status: .human
                            )
                        },
                        badge: NavBadge(text: "\(pendingProposals.count)", tone: .human)
                    )
                )
            }
        }

        var workbookItems: [NavItem] = []
        if activeWorkbook != nil {
            workbookItems.append(
                NavItem(
                    id: hubItemId,
                    title: "All Sheets",
                    icon: "dashboard",
                    href: "/knowledge?kind=sheet"
                )
            )
        }
        workbookItems.append(
            contentsOf: filteredWorkbooks.map { wb in
                NavItem(
                    id: "\(workbookPrefix)\(wb.id)",
                    title: wb.title.isEmpty ? "Untitled Workbook" : wb.title,
                    subtitle: "\(wb.sheetCount) \(wb.sheetCount == 1 ? "sheet" : "sheets") \u{00B7} v\(wb.version)",
                    icon: "table",
                    href: "/sheets/\(wb.id)",
                    contextMenu: [
                        MenuItem(id: openNewTabMenuId, label: "Open in New Tab", icon: "external"),
                        MenuItem(id: deleteWorkbookMenuId, label: "Delete\u{2026}", icon: "trash", destructive: true),
                    ]
                )
            }
        )

        let emptyText: String = {
            if loading && workbooks.isEmpty { return "Loading\u{2026}" }
            return trimmed.isEmpty ? "No workbooks yet." : "No matching workbooks."
        }()

        sections.append(
            NavSection(
                id: "workbooks",
                title: "Workbooks",
                items: workbookItems,
                collapsible: activeWorkbook != nil,
                badge: filteredWorkbooks.isEmpty ? nil : NavBadge(text: "\(filteredWorkbooks.count)"),
                emptyText: emptyText
            )
        )

        let selectedId: String? = {
            if let wb = activeWorkbook, !wb.sheets.isEmpty {
                let clamped = max(0, min(activeSheetIndex, wb.sheets.count - 1))
                return "\(sheetPrefix)\(clamped)"
            }
            return nil
        }()

        return NavModel(
            id: navId,
            title: "Sheets",
            actions: [
                NavAction(id: refreshActionId, label: "Refresh", icon: "refresh"),
                NavAction(id: newWorkbookActionId, label: "New Workbook", icon: "plus", accent: true),
            ],
            search: NavSearch(id: searchId, placeholder: "Filter workbooks\u{2026}", value: search),
            sections: sections,
            selectedId: selectedId
        )
    }

    public static func action(for command: NativeCommand) -> Action? {
        switch command {
        case .navAction(navId, newWorkbookActionId, _, _):
            return .newWorkbook
        case .navAction(navId, refreshActionId, _, _):
            return .refresh
        case .navAction(navId, addSheetActionId, _, _):
            return .addSheet
        case .navAction(navId, importCSVActionId, _, _):
            return .importCSV
        case .navAction(navId, exportCSVActionId, _, _):
            return .exportCSV
        case .navAction(navId, openNewTabMenuId, let itemId?, _):
            guard itemId.hasPrefix(workbookPrefix) else { return nil }
            return .openWorkbook(id: String(itemId.dropFirst(workbookPrefix.count)), newTab: true)
        case .navAction(navId, deleteWorkbookMenuId, let itemId?, _):
            guard itemId.hasPrefix(workbookPrefix) else { return nil }
            return .deleteWorkbook(id: String(itemId.dropFirst(workbookPrefix.count)))
        case .navSearch(navId, searchId, let value):
            return .search(value)
        case .navActivate(navId, let itemId, let newTab):
            if itemId == hubItemId {
                return .openHub(newTab: newTab)
            }
            if itemId.hasPrefix(workbookPrefix) {
                return .openWorkbook(id: String(itemId.dropFirst(workbookPrefix.count)), newTab: newTab)
            }
            if itemId.hasPrefix(sheetPrefix),
               let idx = Int(itemId.dropFirst(sheetPrefix.count))
            {
                return .selectSheet(index: idx)
            }
            if itemId.hasPrefix(proposalPrefix) {
                return .focusProposal(id: String(itemId.dropFirst(proposalPrefix.count)))
            }
            return nil
        default:
            return nil
        }
    }
}
