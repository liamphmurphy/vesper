import Foundation
import VesperClient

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
        let filteredWorkbooks = shNavSheetsFilterWorkbooks(
            workbooks: workbooks.map {
                ShNavSheetWorkbookFilterInput(title: $0.title, description: $0.description, sheetNames: $0.sheetNames)
            },
            search: search
        ).compactMap { idx -> SheetWorkbookSummary? in
            let i = Int(idx)
            return i < workbooks.count ? workbooks[i] : nil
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

        let selectedId: String? = shNavSheetsSelectedId(
            sheetCount: Int64(activeWorkbook?.sheets.count ?? 0),
            activeSheetIndex: Int64(activeSheetIndex)
        )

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
        guard let raw = shNavSheetsRouteCommand(cmd: command.shNavInput) else { return nil }
        switch raw {
        case .newWorkbook: return .newWorkbook
        case .refresh: return .refresh
        case .addSheet: return .addSheet
        case .importCsv: return .importCSV
        case .exportCsv: return .exportCSV
        case .search(let value): return .search(value)
        case .openHub(let newTab): return .openHub(newTab: newTab)
        case .openWorkbook(let id, let newTab): return .openWorkbook(id: id, newTab: newTab)
        case .deleteWorkbook(let id): return .deleteWorkbook(id: id)
        case .selectSheet(let index): return .selectSheet(index: Int(index))
        case .focusProposal(let id): return .focusProposal(id: id)
        }
    }
}
