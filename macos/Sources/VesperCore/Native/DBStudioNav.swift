import Foundation

/// Pure `NavModel` builder and `NativeCommand` parser for Native Database Studio (`/db-studio`).
public enum DBStudioNav: Sendable {
    public static let navId = "db-studio"
    public static let searchId = "db_studio.search"
    public static let tabPickerId = "db_studio.tab"
    public static let refreshActionId = "db_studio.refresh"
    public static let addConnectionActionId = "db_studio.add_connection"

    // Context menu command IDs
    public static let testConnectionMenuId = "db_studio.test_connection"
    public static let deleteConnectionMenuId = "db_studio.delete_connection"
    public static let browseTableMenuId = "db_studio.browse_table"
    public static let generateSelectMenuId = "db_studio.generate_select"
    public static let copyDDLMenuId = "db_studio.copy_ddl"
    public static let deleteQueryMenuId = "db_studio.delete_query"

    // Item ID prefixes
    public static let connectionPrefix = "conn:"
    public static let tablePrefix = "table:"
    public static let queryPrefix = "query:"

    public enum StudioTab: String, CaseIterable, Sendable, Equatable, Hashable {
        case sql
        case erd
        case explain
        case browse

        public var label: String {
            switch self {
            case .sql: return "SQL"
            case .erd: return "ERD"
            case .explain: return "Explain"
            case .browse: return "Table"
            }
        }
    }

    public enum Action: Sendable, Equatable {
        case refresh
        case addConnection
        case search(String)
        case selectTab(StudioTab)
        case selectConnection(id: String)
        case testConnection(id: String)
        case deleteConnection(id: String)
        case selectTable(qualifiedName: String)
        case browseTable(qualifiedName: String)
        case generateSelect(qualifiedName: String)
        case copyDDL(qualifiedName: String)
        case selectSavedQuery(id: String)
        case deleteSavedQuery(id: String)
    }

    public static func navModel(
        connections: [DBConnection],
        selectedConnectionId: String?,
        tables: [DBTableSchema],
        selectedTableId: String?,
        savedQueries: [DBSavedQuery],
        selectedQueryId: String?,
        activeTab: StudioTab,
        search: String = "",
        loadingConnections: Bool = false,
        loadingSchema: Bool = false
    ) -> NavModel {
        let trimmed = search.trimmingCharacters(in: .whitespacesAndNewlines)
        let needle = trimmed.lowercased()

        // Section 1: Connections (builtin -> custom_app -> saved)
        let orderedConnections = connections.sorted { lhs, rhs in
            let rank: (DBConnection) -> Int = { c in
                if c.isBuiltin { return 0 }
                if c.isCustomApp { return 1 }
                return 2
            }
            let r1 = rank(lhs)
            let r2 = rank(rhs)
            if r1 != r2 { return r1 < r2 }
            return lhs.name.localizedCaseInsensitiveCompare(rhs.name) == .orderedAscending
        }

        let connectionItems: [NavItem] = orderedConnections.map { conn in
            let isActive = conn.id == selectedConnectionId
            let badge: NavBadge = {
                if conn.isBuiltin {
                    return NavBadge(text: "RO", tone: .human)
                }
                if conn.isCustomApp || conn.isSQLite {
                    return NavBadge(text: "SQLite", tone: .accent)
                }
                return NavBadge(text: "PG", tone: .neutral)
            }()

            let subtitle: String? = {
                if !conn.lastError.isEmpty { return conn.lastError }
                if !conn.hostLabel.isEmpty { return conn.hostLabel }
                if !conn.databaseName.isEmpty { return conn.databaseName }
                return nil
            }()

            var menu: [MenuItem] = [
                MenuItem(id: testConnectionMenuId, label: "Test Connection", icon: "plug"),
            ]
            if conn.isSaved {
                menu.append(
                    MenuItem(id: deleteConnectionMenuId, label: "Delete Connection\u{2026}", icon: "trash", destructive: true)
                )
            }

            let icon: String = {
                if conn.isBuiltin { return "shield" }
                if conn.isCustomApp { return "database" }
                return conn.readOnlyDefault ? "lock" : "database"
            }()

            let trailing = conn.sizeBytes > 0 ? DBStudioLogic.formatBytes(conn.sizeBytes) : nil

            return NavItem(
                id: "\(connectionPrefix)\(conn.id)",
                title: conn.name.isEmpty ? conn.id : conn.name,
                subtitle: subtitle,
                icon: icon,
                badge: badge,
                status: isActive ? .accent : (!conn.lastError.isEmpty ? .blocked : nil),
                trailing: trailing,
                contextMenu: menu
            )
        }

        // Section 2: Tables & Views
        let filteredTables = needle.isEmpty ? tables : tables.filter { t in
            t.name.lowercased().contains(needle)
                || t.qualifiedName.lowercased().contains(needle)
                || t.columns.contains { $0.name.lowercased().contains(needle) }
        }

        let tableItems: [NavItem] = filteredTables.map { table in
            let colLabel = "\(table.columns.count) col\(table.columns.count == 1 ? "" : "s")"
            let fkCount = table.foreignKeyCount
            let subtitle = fkCount > 0 ? "\(colLabel) · \(fkCount) FK\(fkCount == 1 ? "" : "s")" : colLabel
            let trailing = table.rowEstimate > 0 ? DBStudioLogic.formatRowEstimate(table.rowEstimate) : nil

            return NavItem(
                id: "\(tablePrefix)\(table.qualifiedName)",
                title: table.name,
                subtitle: subtitle,
                icon: table.kind == "view" ? "sliders" : "table",
                badge: table.kind == "view" ? NavBadge(text: "VIEW", tone: .neutral) : nil,
                trailing: trailing,
                contextMenu: [
                    MenuItem(id: browseTableMenuId, label: "Browse Rows", icon: "table"),
                    MenuItem(id: generateSelectMenuId, label: "Generate SELECT", icon: "code"),
                    MenuItem(id: copyDDLMenuId, label: "Copy DDL", icon: "copy"),
                ]
            )
        }

        // Section 3: Saved Queries
        let filteredQueries = needle.isEmpty ? savedQueries : savedQueries.filter { q in
            q.title.lowercased().contains(needle)
                || q.description.lowercased().contains(needle)
                || q.sqlText.lowercased().contains(needle)
        }

        let queryItems: [NavItem] = filteredQueries.map { q in
            let trailing = q.lastRunMs > 0 ? DBStudioLogic.formatDuration(ms: Int64(q.lastRunMs)) : nil
            return NavItem(
                id: "\(queryPrefix)\(q.id)",
                title: q.title.isEmpty ? "Untitled Query" : q.title,
                subtitle: q.description.isEmpty ? nil : q.description,
                icon: "code",
                trailing: trailing,
                contextMenu: [
                    MenuItem(id: deleteQueryMenuId, label: "Delete Query\u{2026}", icon: "trash", destructive: true),
                ]
            )
        }

        let connectionsEmptyText = (loadingConnections && connections.isEmpty)
            ? "Loading connections\u{2026}"
            : "No connections yet."

        let tablesEmptyText: String = {
            if loadingSchema && tables.isEmpty { return "Introspecting schema\u{2026}" }
            if selectedConnectionId == nil { return "Select a connection." }
            return trimmed.isEmpty ? "No tables found." : "No matching tables."
        }()

        let queriesEmptyText = trimmed.isEmpty ? "No saved queries." : "No matching queries."

        let selectedNavItemId: String? = {
            if activeTab == .browse, let selectedTableId {
                return "\(tablePrefix)\(selectedTableId)"
            }
            if activeTab == .sql, let selectedQueryId {
                return "\(queryPrefix)\(selectedQueryId)"
            }
            if let selectedTableId, activeTab == .erd {
                return "\(tablePrefix)\(selectedTableId)"
            }
            return selectedConnectionId.map { "\(connectionPrefix)\($0)" }
        }()

        return NavModel(
            id: navId,
            title: "Database Studio",
            actions: [
                NavAction(id: refreshActionId, label: "Refresh", icon: "refresh"),
                NavAction(id: addConnectionActionId, label: "Add Connection", icon: "plus", accent: true),
            ],
            picker: NavPicker(
                id: tabPickerId,
                value: activeTab.rawValue,
                options: StudioTab.allCases.map { NavPickerOption(value: $0.rawValue, label: $0.label) }
            ),
            search: NavSearch(id: searchId, placeholder: "Filter tables & queries\u{2026}", value: search),
            sections: [
                NavSection(
                    id: "connections",
                    title: "Connections",
                    items: connectionItems,
                    collapsible: true,
                    badge: connections.isEmpty ? nil : NavBadge(text: "\(connections.count)"),
                    emptyText: connectionsEmptyText
                ),
                NavSection(
                    id: "tables",
                    title: "Tables",
                    items: tableItems,
                    collapsible: true,
                    badge: filteredTables.isEmpty ? nil : NavBadge(text: "\(filteredTables.count)"),
                    emptyText: tablesEmptyText
                ),
                NavSection(
                    id: "saved-queries",
                    title: "Saved Queries",
                    items: queryItems,
                    collapsible: true,
                    badge: filteredQueries.isEmpty ? nil : NavBadge(text: "\(filteredQueries.count)"),
                    emptyText: queriesEmptyText
                ),
            ],
            selectedId: selectedNavItemId
        )
    }

    public static func action(for command: NativeCommand) -> Action? {
        switch command {
        case .navAction(navId, refreshActionId, _, _):
            return .refresh
        case .navAction(navId, addConnectionActionId, _, _):
            return .addConnection
        case .navAction(navId, testConnectionMenuId, let itemId?, _):
            guard itemId.hasPrefix(connectionPrefix) else { return nil }
            return .testConnection(id: String(itemId.dropFirst(connectionPrefix.count)))
        case .navAction(navId, deleteConnectionMenuId, let itemId?, _):
            guard itemId.hasPrefix(connectionPrefix) else { return nil }
            return .deleteConnection(id: String(itemId.dropFirst(connectionPrefix.count)))
        case .navAction(navId, browseTableMenuId, let itemId?, _):
            guard itemId.hasPrefix(tablePrefix) else { return nil }
            return .browseTable(qualifiedName: String(itemId.dropFirst(tablePrefix.count)))
        case .navAction(navId, generateSelectMenuId, let itemId?, _):
            guard itemId.hasPrefix(tablePrefix) else { return nil }
            return .generateSelect(qualifiedName: String(itemId.dropFirst(tablePrefix.count)))
        case .navAction(navId, copyDDLMenuId, let itemId?, _):
            guard itemId.hasPrefix(tablePrefix) else { return nil }
            return .copyDDL(qualifiedName: String(itemId.dropFirst(tablePrefix.count)))
        case .navAction(navId, deleteQueryMenuId, let itemId?, _):
            guard itemId.hasPrefix(queryPrefix) else { return nil }
            return .deleteSavedQuery(id: String(itemId.dropFirst(queryPrefix.count)))
        case .navPicker(navId, tabPickerId, let value):
            return StudioTab(rawValue: value).map(Action.selectTab)
        case .navSearch(navId, searchId, let value):
            return .search(value)
        case .navActivate(navId, let itemId, _):
            if itemId.hasPrefix(connectionPrefix) {
                return .selectConnection(id: String(itemId.dropFirst(connectionPrefix.count)))
            }
            if itemId.hasPrefix(tablePrefix) {
                return .selectTable(qualifiedName: String(itemId.dropFirst(tablePrefix.count)))
            }
            if itemId.hasPrefix(queryPrefix) {
                return .selectSavedQuery(id: String(itemId.dropFirst(queryPrefix.count)))
            }
            return nil
        default:
            return nil
        }
    }
}
