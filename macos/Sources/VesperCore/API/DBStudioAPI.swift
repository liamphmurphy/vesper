import Foundation
import VesperClient

// MARK: - Models

public struct DBConnection: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var source: String // "builtin" | "custom_app" | "saved"
    public var name: String
    public var driver: String // "postgres" | "sqlite"
    public var hostLabel: String
    public var databaseName: String
    public var readOnlyDefault: Bool
    public var readOnlyForced: Bool
    public var color: String
    public var sizeBytes: Int64
    public var lastConnectedAt: String?
    public var lastError: String
    public var createdAt: String?
    public var updatedAt: String?

    enum CodingKeys: String, CodingKey {
        case id, source, name, driver, color
        case hostLabel = "host_label"
        case databaseName = "database_name"
        case readOnlyDefault = "read_only_default"
        case readOnlyForced = "read_only_forced"
        case sizeBytes = "size_bytes"
        case lastConnectedAt = "last_connected_at"
        case lastError = "last_error"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        source: String = "saved",
        name: String = "",
        driver: String = "postgres",
        hostLabel: String = "",
        databaseName: String = "",
        readOnlyDefault: Bool = true,
        readOnlyForced: Bool = false,
        color: String = "#6366f1",
        sizeBytes: Int64 = 0,
        lastConnectedAt: String? = nil,
        lastError: String = "",
        createdAt: String? = nil,
        updatedAt: String? = nil
    ) {
        self.id = id
        self.source = source
        self.name = name
        self.driver = driver
        self.hostLabel = hostLabel
        self.databaseName = databaseName
        self.readOnlyDefault = readOnlyDefault
        self.readOnlyForced = readOnlyForced
        self.color = color
        self.sizeBytes = sizeBytes
        self.lastConnectedAt = lastConnectedAt
        self.lastError = lastError
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
        source = try c.decodeIfPresent(String.self, forKey: .source) ?? "saved"
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        driver = try c.decodeIfPresent(String.self, forKey: .driver) ?? "postgres"
        hostLabel = try c.decodeIfPresent(String.self, forKey: .hostLabel) ?? ""
        databaseName = try c.decodeIfPresent(String.self, forKey: .databaseName) ?? ""
        readOnlyDefault = try c.decodeIfPresent(Bool.self, forKey: .readOnlyDefault) ?? true
        readOnlyForced = try c.decodeIfPresent(Bool.self, forKey: .readOnlyForced) ?? false
        color = try c.decodeIfPresent(String.self, forKey: .color) ?? "#6366f1"
        sizeBytes = try c.decodeIfPresent(Int64.self, forKey: .sizeBytes) ?? 0
        lastConnectedAt = try c.decodeIfPresent(String.self, forKey: .lastConnectedAt)
        lastError = try c.decodeIfPresent(String.self, forKey: .lastError) ?? ""
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt)
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt)
    }

    public var isBuiltin: Bool { source == "builtin" || id == "vesper:local" }
    public var isCustomApp: Bool { source == "custom_app" || id.hasPrefix("custom-app:") }
    public var isSaved: Bool { source == "saved" }
    public var isPostgres: Bool { driver.lowercased() == "postgres" }
    public var isSQLite: Bool { driver.lowercased() == "sqlite" }
}

public struct DBConnectionsResponse: Codable, Sendable, Equatable {
    public var connections: [DBConnection]

    public init(connections: [DBConnection] = []) {
        self.connections = connections
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        connections = try c.decodeIfPresent([DBConnection].self, forKey: .connections) ?? []
    }
}

public struct DBCreateConnectionInput: Codable, Sendable, Equatable {
    public var name: String
    public var driver: String
    public var dsn: String?
    public var sqlitePath: String?
    public var readOnlyDefault: Bool?
    public var color: String?

    enum CodingKeys: String, CodingKey {
        case name, driver, dsn, color
        case sqlitePath = "sqlite_path"
        case readOnlyDefault = "read_only_default"
    }

    public init(
        name: String,
        driver: String,
        dsn: String? = nil,
        sqlitePath: String? = nil,
        readOnlyDefault: Bool? = true,
        color: String? = nil
    ) {
        self.name = name
        self.driver = driver
        self.dsn = dsn
        self.sqlitePath = sqlitePath
        self.readOnlyDefault = readOnlyDefault
        self.color = color
    }
}

public struct DBConnectionTestResult: Codable, Sendable, Equatable, Hashable {
    public var ok: Bool
    public var latencyMs: Int64
    public var serverVersion: String
    public var error: String

    enum CodingKeys: String, CodingKey {
        case ok, error
        case latencyMs = "latency_ms"
        case serverVersion = "server_version"
    }

    public init(
        ok: Bool = false,
        latencyMs: Int64 = 0,
        serverVersion: String = "",
        error: String = ""
    ) {
        self.ok = ok
        self.latencyMs = latencyMs
        self.serverVersion = serverVersion
        self.error = error
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        ok = try c.decodeIfPresent(Bool.self, forKey: .ok) ?? false
        latencyMs = try c.decodeIfPresent(Int64.self, forKey: .latencyMs) ?? 0
        serverVersion = try c.decodeIfPresent(String.self, forKey: .serverVersion) ?? ""
        error = try c.decodeIfPresent(String.self, forKey: .error) ?? ""
    }
}

public struct DBColumnSchema: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var name: String
    public var dataType: String
    public var nullable: Bool
    public var defaultValue: String
    public var isPrimaryKey: Bool
    public var isForeignKey: Bool
    public var referencesTable: String
    public var referencesColumn: String

    public var id: String { name }

    enum CodingKeys: String, CodingKey {
        case name, nullable
        case dataType = "data_type"
        case defaultValue = "default_value"
        case isPrimaryKey = "is_primary_key"
        case isForeignKey = "is_foreign_key"
        case referencesTable = "references_table"
        case referencesColumn = "references_column"
    }

    public init(
        name: String,
        dataType: String = "",
        nullable: Bool = true,
        defaultValue: String = "",
        isPrimaryKey: Bool = false,
        isForeignKey: Bool = false,
        referencesTable: String = "",
        referencesColumn: String = ""
    ) {
        self.name = name
        self.dataType = dataType
        self.nullable = nullable
        self.defaultValue = defaultValue
        self.isPrimaryKey = isPrimaryKey
        self.isForeignKey = isForeignKey
        self.referencesTable = referencesTable
        self.referencesColumn = referencesColumn
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        dataType = try c.decodeIfPresent(String.self, forKey: .dataType) ?? ""
        nullable = try c.decodeIfPresent(Bool.self, forKey: .nullable) ?? true
        defaultValue = try c.decodeIfPresent(String.self, forKey: .defaultValue) ?? ""
        isPrimaryKey = try c.decodeIfPresent(Bool.self, forKey: .isPrimaryKey) ?? false
        isForeignKey = try c.decodeIfPresent(Bool.self, forKey: .isForeignKey) ?? false
        referencesTable = try c.decodeIfPresent(String.self, forKey: .referencesTable) ?? ""
        referencesColumn = try c.decodeIfPresent(String.self, forKey: .referencesColumn) ?? ""
    }
}

public struct DBIndexSchema: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var name: String
    public var columns: [String]
    public var unique: Bool
    public var primary: Bool
    public var definition: String

    public var id: String { name }

    enum CodingKeys: String, CodingKey {
        case name, columns, unique, primary, definition
    }

    public init(
        name: String,
        columns: [String] = [],
        unique: Bool = false,
        primary: Bool = false,
        definition: String = ""
    ) {
        self.name = name
        self.columns = columns
        self.unique = unique
        self.primary = primary
        self.definition = definition
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        columns = try c.decodeIfPresent([String].self, forKey: .columns) ?? []
        unique = try c.decodeIfPresent(Bool.self, forKey: .unique) ?? false
        primary = try c.decodeIfPresent(Bool.self, forKey: .primary) ?? false
        definition = try c.decodeIfPresent(String.self, forKey: .definition) ?? ""
    }
}

public struct DBTableSchema: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var schema: String
    public var name: String
    public var kind: String // "table" | "view"
    public var rowEstimate: Int64
    public var columns: [DBColumnSchema]
    public var indexes: [DBIndexSchema]
    public var ddl: String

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

    enum CodingKeys: String, CodingKey {
        case schema, name, kind, columns, indexes, ddl
        case rowEstimate = "row_estimate"
    }

    public init(
        schema: String = "public",
        name: String,
        kind: String = "table",
        rowEstimate: Int64 = 0,
        columns: [DBColumnSchema] = [],
        indexes: [DBIndexSchema] = [],
        ddl: String = ""
    ) {
        self.schema = schema
        self.name = name
        self.kind = kind
        self.rowEstimate = rowEstimate
        self.columns = columns
        self.indexes = indexes
        self.ddl = ddl
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        schema = try c.decodeIfPresent(String.self, forKey: .schema) ?? ""
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? "table"
        rowEstimate = try c.decodeIfPresent(Int64.self, forKey: .rowEstimate) ?? 0
        columns = try c.decodeIfPresent([DBColumnSchema].self, forKey: .columns) ?? []
        indexes = try c.decodeIfPresent([DBIndexSchema].self, forKey: .indexes) ?? []
        ddl = try c.decodeIfPresent(String.self, forKey: .ddl) ?? ""
    }
}

public struct DBForeignKeyEdge: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var constraintName: String
    public var fromSchema: String
    public var fromTable: String
    public var fromColumn: String
    public var toSchema: String
    public var toTable: String
    public var toColumn: String

    public var fromQualifiedTable: String {
        fromSchema.isEmpty ? fromTable : "\(fromSchema).\(fromTable)"
    }

    public var toQualifiedTable: String {
        toSchema.isEmpty ? toTable : "\(toSchema).\(toTable)"
    }

    public var id: String {
        "\(constraintName)|\(fromQualifiedTable).\(fromColumn)->\(toQualifiedTable).\(toColumn)"
    }

    enum CodingKeys: String, CodingKey {
        case constraintName = "constraint_name"
        case fromSchema = "from_schema"
        case fromTable = "from_table"
        case fromColumn = "from_column"
        case toSchema = "to_schema"
        case toTable = "to_table"
        case toColumn = "to_column"
    }

    public init(
        constraintName: String = "",
        fromSchema: String = "public",
        fromTable: String,
        fromColumn: String,
        toSchema: String = "public",
        toTable: String,
        toColumn: String
    ) {
        self.constraintName = constraintName
        self.fromSchema = fromSchema
        self.fromTable = fromTable
        self.fromColumn = fromColumn
        self.toSchema = toSchema
        self.toTable = toTable
        self.toColumn = toColumn
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        constraintName = try c.decodeIfPresent(String.self, forKey: .constraintName) ?? ""
        fromSchema = try c.decodeIfPresent(String.self, forKey: .fromSchema) ?? ""
        fromTable = try c.decodeIfPresent(String.self, forKey: .fromTable) ?? ""
        fromColumn = try c.decodeIfPresent(String.self, forKey: .fromColumn) ?? ""
        toSchema = try c.decodeIfPresent(String.self, forKey: .toSchema) ?? ""
        toTable = try c.decodeIfPresent(String.self, forKey: .toTable) ?? ""
        toColumn = try c.decodeIfPresent(String.self, forKey: .toColumn) ?? ""
    }
}

public struct DBSchemaGraph: Codable, Sendable, Equatable, Hashable {
    public var connectionId: String
    public var driver: String
    public var tables: [DBTableSchema]
    public var foreignKeys: [DBForeignKeyEdge]
    public var summaryDDL: String

    enum CodingKeys: String, CodingKey {
        case driver, tables
        case connectionId = "connection_id"
        case foreignKeys = "foreign_keys"
        case summaryDDL = "summary_ddl"
    }

    public init(
        connectionId: String = "",
        driver: String = "postgres",
        tables: [DBTableSchema] = [],
        foreignKeys: [DBForeignKeyEdge] = [],
        summaryDDL: String = ""
    ) {
        self.connectionId = connectionId
        self.driver = driver
        self.tables = tables
        self.foreignKeys = foreignKeys
        self.summaryDDL = summaryDDL
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        connectionId = try c.decodeIfPresent(String.self, forKey: .connectionId) ?? ""
        driver = try c.decodeIfPresent(String.self, forKey: .driver) ?? "postgres"
        tables = try c.decodeIfPresent([DBTableSchema].self, forKey: .tables) ?? []
        foreignKeys = try c.decodeIfPresent([DBForeignKeyEdge].self, forKey: .foreignKeys) ?? []
        summaryDDL = try c.decodeIfPresent(String.self, forKey: .summaryDDL) ?? ""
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

public struct DBExplainNode: Codable, Sendable, Equatable, Hashable {
    public var nodeType: String
    public var relationName: String
    public var alias: String
    public var indexName: String
    public var startupCost: Double
    public var totalCost: Double
    public var planRows: Double
    public var actualRows: Double
    public var actualTotalTimeMs: Double
    public var actualLoops: Double
    public var sharedHitBlocks: Int64
    public var sharedReadBlocks: Int64
    public var filter: String
    public var detail: String
    public var sharePct: Double
    public var warnings: [String]
    public var children: [DBExplainNode]

    enum CodingKeys: String, CodingKey {
        case alias, filter, detail, warnings, children
        case nodeType = "node_type"
        case relationName = "relation_name"
        case indexName = "index_name"
        case startupCost = "startup_cost"
        case totalCost = "total_cost"
        case planRows = "plan_rows"
        case actualRows = "actual_rows"
        case actualTotalTimeMs = "actual_total_time_ms"
        case actualLoops = "actual_loops"
        case sharedHitBlocks = "shared_hit_blocks"
        case sharedReadBlocks = "shared_read_blocks"
        case sharePct = "share_pct"
    }

    public init(
        nodeType: String = "",
        relationName: String = "",
        alias: String = "",
        indexName: String = "",
        startupCost: Double = 0,
        totalCost: Double = 0,
        planRows: Double = 0,
        actualRows: Double = 0,
        actualTotalTimeMs: Double = 0,
        actualLoops: Double = 0,
        sharedHitBlocks: Int64 = 0,
        sharedReadBlocks: Int64 = 0,
        filter: String = "",
        detail: String = "",
        sharePct: Double = 0,
        warnings: [String] = [],
        children: [DBExplainNode] = []
    ) {
        self.nodeType = nodeType
        self.relationName = relationName
        self.alias = alias
        self.indexName = indexName
        self.startupCost = startupCost
        self.totalCost = totalCost
        self.planRows = planRows
        self.actualRows = actualRows
        self.actualTotalTimeMs = actualTotalTimeMs
        self.actualLoops = actualLoops
        self.sharedHitBlocks = sharedHitBlocks
        self.sharedReadBlocks = sharedReadBlocks
        self.filter = filter
        self.detail = detail
        self.sharePct = sharePct
        self.warnings = warnings
        self.children = children
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        nodeType = try c.decodeIfPresent(String.self, forKey: .nodeType) ?? ""
        relationName = try c.decodeIfPresent(String.self, forKey: .relationName) ?? ""
        alias = try c.decodeIfPresent(String.self, forKey: .alias) ?? ""
        indexName = try c.decodeIfPresent(String.self, forKey: .indexName) ?? ""
        startupCost = try c.decodeIfPresent(Double.self, forKey: .startupCost) ?? 0
        totalCost = try c.decodeIfPresent(Double.self, forKey: .totalCost) ?? 0
        planRows = try c.decodeIfPresent(Double.self, forKey: .planRows) ?? 0
        actualRows = try c.decodeIfPresent(Double.self, forKey: .actualRows) ?? 0
        actualTotalTimeMs = try c.decodeIfPresent(Double.self, forKey: .actualTotalTimeMs) ?? 0
        actualLoops = try c.decodeIfPresent(Double.self, forKey: .actualLoops) ?? 0
        sharedHitBlocks = try c.decodeIfPresent(Int64.self, forKey: .sharedHitBlocks) ?? 0
        sharedReadBlocks = try c.decodeIfPresent(Int64.self, forKey: .sharedReadBlocks) ?? 0
        filter = try c.decodeIfPresent(String.self, forKey: .filter) ?? ""
        detail = try c.decodeIfPresent(String.self, forKey: .detail) ?? ""
        sharePct = try c.decodeIfPresent(Double.self, forKey: .sharePct) ?? 0
        warnings = try c.decodeIfPresent([String].self, forKey: .warnings) ?? []
        children = try c.decodeIfPresent([DBExplainNode].self, forKey: .children) ?? []
    }
}

public struct DBExplainPlan: Codable, Sendable, Equatable, Hashable {
    public var driver: String
    public var analyze: Bool
    public var totalTimeMs: Double
    public var totalCost: Double
    public var root: DBExplainNode?
    public var hints: [String]
    public var rawText: String

    enum CodingKeys: String, CodingKey {
        case driver, analyze, root, hints
        case totalTimeMs = "total_time_ms"
        case totalCost = "total_cost"
        case rawText = "raw_text"
    }

    public init(
        driver: String = "postgres",
        analyze: Bool = true,
        totalTimeMs: Double = 0,
        totalCost: Double = 0,
        root: DBExplainNode? = nil,
        hints: [String] = [],
        rawText: String = ""
    ) {
        self.driver = driver
        self.analyze = analyze
        self.totalTimeMs = totalTimeMs
        self.totalCost = totalCost
        self.root = root
        self.hints = hints
        self.rawText = rawText
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        driver = try c.decodeIfPresent(String.self, forKey: .driver) ?? "postgres"
        analyze = try c.decodeIfPresent(Bool.self, forKey: .analyze) ?? true
        totalTimeMs = try c.decodeIfPresent(Double.self, forKey: .totalTimeMs) ?? 0
        totalCost = try c.decodeIfPresent(Double.self, forKey: .totalCost) ?? 0
        root = try c.decodeIfPresent(DBExplainNode.self, forKey: .root)
        hints = try c.decodeIfPresent([String].self, forKey: .hints) ?? []
        rawText = try c.decodeIfPresent(String.self, forKey: .rawText) ?? ""
    }
}

public struct DBSavedQuery: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var connectionKey: String
    public var title: String
    public var description: String
    public var sqlText: String
    public var lastRunMs: Int
    public var lastRowCount: Int
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, title, description
        case connectionKey = "connection_key"
        case sqlText = "sql_text"
        case lastRunMs = "last_run_ms"
        case lastRowCount = "last_row_count"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        connectionKey: String = "",
        title: String = "",
        description: String = "",
        sqlText: String = "",
        lastRunMs: Int = 0,
        lastRowCount: Int = 0,
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.connectionKey = connectionKey
        self.title = title
        self.description = description
        self.sqlText = sqlText
        self.lastRunMs = lastRunMs
        self.lastRowCount = lastRowCount
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
        connectionKey = try c.decodeIfPresent(String.self, forKey: .connectionKey) ?? ""
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        description = try c.decodeIfPresent(String.self, forKey: .description) ?? ""
        sqlText = try c.decodeIfPresent(String.self, forKey: .sqlText) ?? ""
        lastRunMs = try c.decodeIfPresent(Int.self, forKey: .lastRunMs) ?? 0
        lastRowCount = try c.decodeIfPresent(Int.self, forKey: .lastRowCount) ?? 0
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

public struct DBSavedQueriesResponse: Codable, Sendable, Equatable {
    public var queries: [DBSavedQuery]

    public init(queries: [DBSavedQuery] = []) {
        self.queries = queries
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        queries = try c.decodeIfPresent([DBSavedQuery].self, forKey: .queries) ?? []
    }
}

public struct DBSaveQueryInput: Codable, Sendable, Equatable {
    public var id: String?
    public var connectionKey: String
    public var title: String
    public var description: String?
    public var sqlText: String
    public var lastRunMs: Int?
    public var lastRowCount: Int?

    enum CodingKeys: String, CodingKey {
        case id, title, description
        case connectionKey = "connection_key"
        case sqlText = "sql_text"
        case lastRunMs = "last_run_ms"
        case lastRowCount = "last_row_count"
    }

    public init(
        id: String? = nil,
        connectionKey: String,
        title: String,
        description: String? = nil,
        sqlText: String,
        lastRunMs: Int? = nil,
        lastRowCount: Int? = nil
    ) {
        self.id = id
        self.connectionKey = connectionKey
        self.title = title
        self.description = description
        self.sqlText = sqlText
        self.lastRunMs = lastRunMs
        self.lastRowCount = lastRowCount
    }
}

public struct DBExportSheetResponse: Codable, Sendable, Equatable, Hashable {
    public var workbookId: String
    public var title: String
    public var rowCount: Int
    public var href: String

    enum CodingKeys: String, CodingKey {
        case title, href
        case workbookId = "workbook_id"
        case rowCount = "row_count"
    }

    public init(
        workbookId: String = "",
        title: String = "",
        rowCount: Int = 0,
        href: String = ""
    ) {
        self.workbookId = workbookId
        self.title = title
        self.rowCount = rowCount
        self.href = href
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        workbookId = try c.decodeIfPresent(String.self, forKey: .workbookId) ?? ""
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        rowCount = try c.decodeIfPresent(Int.self, forKey: .rowCount) ?? 0
        href = try c.decodeIfPresent(String.self, forKey: .href) ?? ""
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
    private struct PathReq: Encodable {
        let route: String
        let id: String?
        let schema: String?
        let table: String?
    }

    private struct PathResp: Decodable {
        let path: String
    }

    private static func rustPath(
        _ route: String,
        id: String? = nil,
        schema: String? = nil,
        table: String? = nil,
        fallback: String
    ) -> String {
        let req = PathReq(route: route, id: id, schema: schema, table: table)
        let json = enToolsCall(op: "db.api_path", inputJson: RustBridge.encode(req))
        return RustBridge.decode(PathResp.self, from: json)?.path ?? fallback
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
