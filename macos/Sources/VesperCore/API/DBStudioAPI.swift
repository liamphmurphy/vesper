import Foundation
import VesperClient

// MARK: - Models

extension DBConnection {
    public var isBuiltin: Bool { source == "builtin" || id == "vesper:local" }
    public var isCustomApp: Bool { source == "custom_app" || id.hasPrefix("custom-app:") }
    public var isSaved: Bool { source == "saved" }
    public var isPostgres: Bool { driver.lowercased() == "postgres" }
    public var isSQLite: Bool { driver.lowercased() == "sqlite" }
}


extension DBColumnSchema: Identifiable {
    public var id: String { name }
}

extension DBIndexSchema: Identifiable {
    public var id: String { name }
}

extension DBTableSchema: Identifiable {
    public var qualifiedName: String {
        schema.isEmpty ? name : "\(schema).\(name)"
    }
    public var id: String { qualifiedName }
    public var primaryKeyCount: Int {
        columns.filter(\.isPrimaryKey).count
    }
    public var foreignKeyCount: Int {
        columns.filter(\.isForeignKey).count
    }
}

extension DBForeignKeyEdge: Identifiable {
    public var fromQualifiedTable: String {
        fromSchema.isEmpty ? fromTable : "\(fromSchema).\(fromTable)"
    }
    public var toQualifiedTable: String {
        toSchema.isEmpty ? toTable : "\(toSchema).\(toTable)"
    }
    public var id: String {
        "\(constraintName)|\(fromQualifiedTable).\(fromColumn)->\(toQualifiedTable).\(toColumn)"
    }
}


public struct DBQueryResult: Codable, Sendable, Equatable, Hashable {
    public var columns: [String]
    public var columnTypes: [String]
    public var rows: [[AnyJSONValue]]
    public var rowCount: Int
    public var totalEstimate: Int64
    public var truncated: Bool
    public var durationMs: Int64
    public var readOnly: Bool
    public var rowsAffected: Int64

    enum CodingKeys: String, CodingKey {
        case columns, rows, truncated
        case columnTypes = "column_types"
        case rowCount = "row_count"
        case totalEstimate = "total_estimate"
        case durationMs = "duration_ms"
        case readOnly = "read_only"
        case rowsAffected = "rows_affected"
    }

    public init(
        columns: [String] = [],
        columnTypes: [String] = [],
        rows: [[AnyJSONValue]] = [],
        rowCount: Int = 0,
        totalEstimate: Int64 = 0,
        truncated: Bool = false,
        durationMs: Int64 = 0,
        readOnly: Bool = true,
        rowsAffected: Int64 = 0
    ) {
        self.columns = columns
        self.columnTypes = columnTypes
        self.rows = rows
        self.rowCount = rowCount
        self.totalEstimate = totalEstimate
        self.truncated = truncated
        self.durationMs = durationMs
        self.readOnly = readOnly
        self.rowsAffected = rowsAffected
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        columns = try c.decodeIfPresent([String].self, forKey: .columns) ?? []
        columnTypes = try c.decodeIfPresent([String].self, forKey: .columnTypes) ?? []
        rows = try c.decodeIfPresent([[AnyJSONValue]].self, forKey: .rows) ?? []
        rowCount = try c.decodeIfPresent(Int.self, forKey: .rowCount) ?? rows.count
        totalEstimate = try c.decodeIfPresent(Int64.self, forKey: .totalEstimate) ?? 0
        truncated = try c.decodeIfPresent(Bool.self, forKey: .truncated) ?? false
        durationMs = try c.decodeIfPresent(Int64.self, forKey: .durationMs) ?? 0
        readOnly = try c.decodeIfPresent(Bool.self, forKey: .readOnly) ?? true
        rowsAffected = try c.decodeIfPresent(Int64.self, forKey: .rowsAffected) ?? 0
    }
}


// MARK: - Request Bodies

private struct RunQueryBody: Encodable, Sendable {
    var sql: String
    var readOnly: Bool
    var maxRows: Int?
    var timeoutMs: Int?

    enum CodingKeys: String, CodingKey {
        case sql
        case readOnly = "read_only"
        case maxRows = "max_rows"
        case timeoutMs = "timeout_ms"
    }
}

private struct ExplainQueryBody: Encodable, Sendable {
    var sql: String
    var analyze: Bool
}

private struct ExportSheetBody: Encodable, Sendable {
    var title: String?
    var sql: String?
    var columns: [String]?
    var rows: [[AnyJSONValue]]?
}

// MARK: - API Request Builders

public enum DBStudioAPI: Sendable {
    private static func rustPath(
        _ route: String,
        id: String? = nil,
        schema: String? = nil,
        table: String? = nil,
        fallback: String
    ) -> String {
        enApiDbPath(route: route, id: id, schema: schema, table: table) ?? fallback
    }

    /// GET /api/v1/db-studio/connections
    public static func listConnections() -> APIRequest<DBConnectionsResponse> {
        .get(rustPath("connections", fallback: "/db-studio/connections"))
    }

    /// POST /api/v1/db-studio/connections
    public static func createConnection(_ input: DBCreateConnectionInput) -> APIRequest<DBConnection> {
        .post(rustPath("connections", fallback: "/db-studio/connections"), body: .json(input))
    }

    /// DELETE /api/v1/db-studio/connections/{id} (204 No Content)
    public static func deleteConnection(id: String) -> APIRequest<APIEmpty> {
        .delete(
            rustPath("delete_connection", id: id, fallback: "/db-studio/connections/\(APIPath.escape(id))"),
            template: "/db-studio/connections/{id}",
            decode: .empty
        )
    }

    /// POST /api/v1/db-studio/connections/{id}/test
    public static func testConnection(id: String) -> APIRequest<DBConnectionTestResult> {
        .post(
            rustPath("test_connection", id: id, fallback: "/db-studio/connections/\(APIPath.escape(id))/test"),
            template: "/db-studio/connections/{id}/test"
        )
    }

    /// GET /api/v1/db-studio/connections/{id}/schema
    public static func inspectSchema(connectionId: String) -> APIRequest<DBSchemaGraph> {
        .get(
            rustPath("inspect_schema", id: connectionId, fallback: "/db-studio/connections/\(APIPath.escape(connectionId))/schema"),
            template: "/db-studio/connections/{id}/schema"
        )
    }

    /// GET /api/v1/db-studio/connections/{id}/tables/{schema}/{table}/rows
    public static func browseTable(
        connectionId: String,
        schema: String,
        table: String,
        limit: Int = 100,
        offset: Int = 0,
        sortCol: String? = nil,
        sortDir: String? = nil
    ) -> APIRequest<DBQueryResult> {
        let safeSchema = schema.isEmpty ? "main" : schema
        let path = rustPath(
            "browse_table",
            id: connectionId,
            schema: schema,
            table: table,
            fallback: "/db-studio/connections/\(APIPath.escape(connectionId))/tables/\(APIPath.escape(safeSchema))/\(APIPath.escape(table))/rows"
        )
        return .get(
            path,
            template: "/db-studio/connections/{id}/tables/{schema}/{table}/rows",
            query: APIQuery.items(
                ("limit", limit),
                ("offset", offset),
                ("sort_col", sortCol.flatMap { $0.isEmpty ? nil : $0 }),
                ("sort_dir", sortDir.flatMap { $0.isEmpty ? nil : $0 })
            )
        )
    }

    /// POST /api/v1/db-studio/connections/{id}/query
    public static func runQuery(
        connectionId: String,
        sql: String,
        readOnly: Bool = true,
        maxRows: Int = 500,
        timeoutMs: Int = 10000
    ) -> APIRequest<DBQueryResult> {
        .post(
            rustPath("run_query", id: connectionId, fallback: "/db-studio/connections/\(APIPath.escape(connectionId))/query"),
            template: "/db-studio/connections/{id}/query",
            body: .json(RunQueryBody(sql: sql, readOnly: readOnly, maxRows: maxRows, timeoutMs: timeoutMs))
        )
    }

    /// POST /api/v1/db-studio/connections/{id}/explain
    public static func explainQuery(
        connectionId: String,
        sql: String,
        analyze: Bool = true
    ) -> APIRequest<DBExplainPlan> {
        .post(
            rustPath("explain_query", id: connectionId, fallback: "/db-studio/connections/\(APIPath.escape(connectionId))/explain"),
            template: "/db-studio/connections/{id}/explain",
            body: .json(ExplainQueryBody(sql: sql, analyze: analyze))
        )
    }

    /// POST /api/v1/db-studio/connections/{id}/export-sheet
    public static func exportToSheet(
        connectionId: String,
        title: String? = nil,
        sql: String? = nil,
        columns: [String]? = nil,
        rows: [[AnyJSONValue]]? = nil
    ) -> APIRequest<DBExportSheetResponse> {
        .post(
            rustPath("export_sheet", id: connectionId, fallback: "/db-studio/connections/\(APIPath.escape(connectionId))/export-sheet"),
            template: "/db-studio/connections/{id}/export-sheet",
            body: .json(ExportSheetBody(title: title, sql: sql, columns: columns, rows: rows))
        )
    }

    /// GET /api/v1/db-studio/queries?connection_key=...
    public static func listSavedQueries(connectionKey: String? = nil) -> APIRequest<DBSavedQueriesResponse> {
        .get(
            rustPath("saved_queries", fallback: "/db-studio/queries"),
            query: APIQuery.items(
                ("connection_key", connectionKey.flatMap { $0.isEmpty ? nil : $0 })
            )
        )
    }

    /// POST /api/v1/db-studio/queries
    public static func saveQuery(_ input: DBSaveQueryInput) -> APIRequest<DBSavedQuery> {
        .post(rustPath("saved_queries", fallback: "/db-studio/queries"), body: .json(input))
    }

    /// DELETE /api/v1/db-studio/queries/{id} (204 No Content)
    public static func deleteSavedQuery(id: String) -> APIRequest<APIEmpty> {
        .delete(
            rustPath("delete_saved_query", id: id, fallback: "/db-studio/queries/\(APIPath.escape(id))"),
            template: "/db-studio/queries/{id}",
            decode: .empty
        )
    }
}
