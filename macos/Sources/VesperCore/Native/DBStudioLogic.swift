import Foundation
import VesperClient

private func encodeJSONString<T: Encodable>(_ value: T) -> String {
    guard let data = try? JSONEncoder().encode(value),
          let str = String(data: data, encoding: .utf8)
    else { return "null" }
    return str
}

// MARK: - AnyJSONValue

/// Decodes heterogeneous SQL cell values (string, int, double, bool, null, array, object)
/// with clean display formatting and type classification.
public enum AnyJSONValue: Codable, Sendable, Equatable, Hashable {
    case null
    case bool(Bool)
    case int(Int64)
    case double(Double)
    case string(String)
    case array([AnyJSONValue])
    case object([String: AnyJSONValue])

    public init(from decoder: any Decoder) throws {
        let c = try decoder.singleValueContainer()
        if c.decodeNil() {
            self = .null
        } else if let v = try? c.decode(Bool.self) {
            self = .bool(v)
        } else if let v = try? c.decode(Int64.self) {
            self = .int(v)
        } else if let v = try? c.decode(Double.self) {
            self = .double(v)
        } else if let v = try? c.decode(String.self) {
            self = .string(v)
        } else if let v = try? c.decode([AnyJSONValue].self) {
            self = .array(v)
        } else {
            self = .object(try c.decode([String: AnyJSONValue].self))
        }
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.singleValueContainer()
        switch self {
        case .null: try c.encodeNil()
        case .bool(let v): try c.encode(v)
        case .int(let v): try c.encode(v)
        case .double(let v): try c.encode(v)
        case .string(let v): try c.encode(v)
        case .array(let v): try c.encode(v)
        case .object(let v): try c.encode(v)
        }
    }

    public var isNull: Bool {
        if case .null = self { return true }
        return false
    }

    public var isNumeric: Bool {
        switch self {
        case .int, .double: return true
        default: return false
        }
    }

    public var numericValue: Double? {
        switch self {
        case .int(let v): return Double(v)
        case .double(let v): return v
        default: return nil
        }
    }

    /// Clean human-readable cell representation.
    public var displayString: String {
        if case .double(let v) = self, !v.isFinite {
            return String(v)
        }
        return enTlDbFormatCell(valueJson: encodeJSONString(self)).displayString
    }

    /// Raw value string for CSV export (null becomes empty string).
    public var csvString: String {
        if case .double(let v) = self, !v.isFinite {
            return String(v)
        }
        return enTlDbFormatCell(valueJson: encodeJSONString(self)).csvString
    }
}

// MARK: - ERD Layout Models

public struct ERDCardFrame: Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var table: DBTableSchema
    public var x: Double
    public var y: Double
    public var width: Double
    public var height: Double
    public var clusterIndex: Int

    public init(
        id: String,
        table: DBTableSchema,
        x: Double,
        y: Double,
        width: Double,
        height: Double,
        clusterIndex: Int
    ) {
        self.id = id
        self.table = table
        self.x = x
        self.y = y
        self.width = width
        self.height = height
        self.clusterIndex = clusterIndex
    }

    public var minX: Double { x }
    public var maxX: Double { x + width }
    public var minY: Double { y }
    public var maxY: Double { y + height }
    public var midX: Double { x + width / 2.0 }
    public var midY: Double { y + height / 2.0 }
}

public struct ERDLayoutResult: Sendable, Equatable {
    public var frames: [ERDCardFrame]
    public var framesById: [String: ERDCardFrame]
    public var canvasWidth: Double
    public var canvasHeight: Double

    public init(
        frames: [ERDCardFrame] = [],
        framesById: [String: ERDCardFrame] = [:],
        canvasWidth: Double = 800,
        canvasHeight: Double = 600
    ) {
        self.frames = frames
        self.framesById = framesById
        self.canvasWidth = canvasWidth
        self.canvasHeight = canvasHeight
    }
}

// MARK: - EXPLAIN Tree Models

public typealias ExplainSeverity = EnTlDbExplainSeverity

extension EnTlDbExplainSeverity: RawRepresentable {
    public var rawValue: String {
        switch self {
        case .normal: "normal"
        case .warning: "warning"
        case .critical: "critical"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "normal": self = .normal
        case "warning": self = .warning
        case "critical": self = .critical
        default: return nil
        }
    }
}

public struct ExplainFlatRow: Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var node: DBExplainNode
    public var depth: Int
    public var parentId: String?
    public var isLastChild: Bool
    public var ancestorHasMoreSiblings: [Bool]
    public var severity: ExplainSeverity
    public var rowSkewRatio: Double?

    public init(
        id: String,
        node: DBExplainNode,
        depth: Int,
        parentId: String? = nil,
        isLastChild: Bool = true,
        ancestorHasMoreSiblings: [Bool] = [],
        severity: ExplainSeverity = .normal,
        rowSkewRatio: Double? = nil
    ) {
        self.id = id
        self.node = node
        self.depth = depth
        self.parentId = parentId
        self.isLastChild = isLastChild
        self.ancestorHasMoreSiblings = ancestorHasMoreSiblings
        self.severity = severity
        self.rowSkewRatio = rowSkewRatio
    }
}

// MARK: - Pure Logic

public enum DBStudioLogic: Sendable {
    public static let erdCardWidth: Double = 244
    public static let erdMaxVisibleColumns: Int = 10
    public static let erdHeaderHeight: Double = 36
    public static let erdRowHeight: Double = 22
    public static let erdFooterHeight: Double = 22
    public static let erdHorizontalGap: Double = 52
    public static let erdVerticalGap: Double = 36
    public static let erdClusterGap: Double = 72
    public static let erdPadding: Double = 40

    private static func rustConnection(_ c: DBConnection) -> EnTlDbConnectionInfo {
        EnTlDbConnectionInfo(
            id: c.id,
            source: c.source,
            name: c.name,
            driver: c.driver,
            hostLabel: c.hostLabel,
            databaseName: c.databaseName,
            readOnlyDefault: c.readOnlyDefault,
            readOnlyForced: c.readOnlyForced
        )
    }

    private static func rustColumn(_ c: DBColumnSchema) -> EnTlDbColumnSchema {
        EnTlDbColumnSchema(
            name: c.name,
            dataType: c.dataType,
            nullable: c.nullable,
            defaultValue: c.defaultValue,
            isPrimaryKey: c.isPrimaryKey,
            isForeignKey: c.isForeignKey,
            referencesTable: c.referencesTable,
            referencesColumn: c.referencesColumn
        )
    }

    private static func rustTable(_ t: DBTableSchema) -> EnTlDbTableSchema {
        EnTlDbTableSchema(
            schema: t.schema,
            name: t.name,
            kind: t.kind,
            rowEstimate: t.rowEstimate,
            columns: t.columns.map(rustColumn),
            ddl: t.ddl
        )
    }

    private static func rustFK(_ fk: DBForeignKeyEdge) -> EnTlDbForeignKeyEdge {
        EnTlDbForeignKeyEdge(
            constraintName: fk.constraintName,
            fromSchema: fk.fromSchema,
            fromTable: fk.fromTable,
            fromColumn: fk.fromColumn,
            toSchema: fk.toSchema,
            toTable: fk.toTable,
            toColumn: fk.toColumn
        )
    }

    private static func rustSchema(_ s: DBSchemaGraph) -> EnTlDbSchemaGraph {
        EnTlDbSchemaGraph(
            connectionId: s.connectionId,
            driver: s.driver,
            tables: s.tables.map(rustTable),
            foreignKeys: s.foreignKeys.map(rustFK),
            summaryDdl: s.summaryDDL
        )
    }

    private static func resolveNode(root: DBExplainNode, path: [Int64]) -> DBExplainNode? {
        var current = root
        for idx in path {
            let i = Int(idx)
            guard i >= 0, i < current.children.count else { return nil }
            current = current.children[i]
        }
        return current
    }

    // MARK: CSV & JSON Formatting

    /// Formats tabular query results into an RFC 4180 compliant CSV string.
    public static func formatCSV(columns: [String], rows: [[AnyJSONValue]]) -> String {
        enTlDbFormatCsv(columns: columns, rowsJson: encodeJSONString(rows))
    }

    /// Formats tabular query results into a deterministic, pretty-printed JSON array of objects.
    public static func formatJSON(columns: [String], rows: [[AnyJSONValue]]) -> String {
        enTlDbFormatJson(columns: columns, rowsJson: encodeJSONString(rows))
    }

    // MARK: Persona Schema Prompt Builder

    /// Builds a structured prompt with connection metadata, compact DDL, active SQL,
    /// and any last error or EXPLAIN plan for "Ask Persona with Schema Context".
    public static func buildPersonaSchemaPrompt(
        connection: DBConnection?,
        schema: DBSchemaGraph?,
        selectedTables: [DBTableSchema] = [],
        sql: String = "",
        lastError: String? = nil,
        explainPlan: DBExplainPlan? = nil
    ) -> String {
        enTlDbBuildPersonaSchemaPrompt(
            connection: connection.map(rustConnection),
            schema: schema.map(rustSchema),
            selectedTables: selectedTables.map(rustTable),
            sql: sql,
            lastError: lastError,
            explainPlanJson: explainPlan.map(encodeJSONString)
        )
    }

    // MARK: Deterministic ERD Layout

    /// Computes clean non-overlapping card frames for up to 100+ tables, grouping
    /// FK-connected components together in deterministic BFS order.
    public static func layoutERD(
        tables: [DBTableSchema],
        foreignKeys: [DBForeignKeyEdge]
    ) -> ERDLayoutResult {
        guard !tables.isEmpty else {
            return ERDLayoutResult(frames: [], framesById: [:], canvasWidth: 800, canvasHeight: 600)
        }
        let tableById = Dictionary(tables.map { ($0.qualifiedName, $0) }, uniquingKeysWith: { first, _ in first })
        let out = enTlDbLayoutErd(
            tables: tables.map(rustTable),
            foreignKeys: foreignKeys.map(rustFK)
        )
        var frames: [ERDCardFrame] = []
        var framesById: [String: ERDCardFrame] = [:]
        frames.reserveCapacity(out.frames.count)
        for item in out.frames {
            guard let table = tableById[item.id] else { continue }
            let frame = ERDCardFrame(
                id: item.id,
                table: table,
                x: item.x,
                y: item.y,
                width: item.width,
                height: item.height,
                clusterIndex: Int(item.clusterIndex)
            )
            frames.append(frame)
            framesById[item.id] = frame
        }
        return ERDLayoutResult(
            frames: frames,
            framesById: framesById,
            canvasWidth: out.canvasWidth,
            canvasHeight: out.canvasHeight
        )
    }

    // MARK: EXPLAIN Tree Flattening & Severity

    /// Flattens a recursive `DBExplainNode` tree into an ordered list of display rows
    /// with depth, parent references, and tree-connector flags.
    public static func flattenExplainTree(root: DBExplainNode?) -> [ExplainFlatRow] {
        guard let root else { return [] }
        return enTlDbFlattenExplainTree(rootJson: encodeJSONString(root)).compactMap { row in
            guard let node = resolveNode(root: root, path: row.childPath) else { return nil }
            return ExplainFlatRow(
                id: row.id,
                node: node,
                depth: Int(row.depth),
                parentId: row.parentId,
                isLastChild: row.isLastChild,
                ancestorHasMoreSiblings: row.ancestorHasMoreSiblings,
                severity: row.severity,
                rowSkewRatio: row.rowSkewRatio
            )
        }
    }

    /// Computes the factor between actual and planned rows when both are positive and skewed.
    public static func rowSkewRatio(planRows: Double, actualRows: Double) -> Double? {
        guard planRows.isFinite, actualRows.isFinite else { return nil }
        return enTlDbRowSkewRatio(planRows: planRows, actualRows: actualRows)
    }

    /// Classifies an EXPLAIN node's performance severity for visual highlighting.
    public static func explainSeverity(for node: DBExplainNode) -> ExplainSeverity {
        enTlDbExplainSeverity(input: EnTlDbExplainSeverityInput(
            nodeType: node.nodeType,
            warnings: node.warnings,
            planRows: node.planRows,
            actualRows: node.actualRows,
            sharePct: node.sharePct
        ))
    }

    // MARK: Formatting & Query Helpers

    public static func formatRowEstimate(_ count: Int64) -> String {
        enTlDbFormatRowEstimate(count: count)
    }

    public static func formatDuration(ms: Int64) -> String {
        enTlDbFormatDurationInt(ms: ms)
    }

    public static func formatDuration(ms: Double) -> String {
        guard ms.isFinite else { return "0ms" }
        return enTlDbFormatDurationDouble(ms: ms)
    }

    public static func formatBytes(_ bytes: Int64) -> String {
        enTlDbFormatBytes(bytes: bytes)
    }

    public static func generateSelectSQL(table: DBTableSchema, driver: String, limit: Int = 100) -> String {
        enTlDbGenerateSelectSql(schema: table.schema, name: table.name, driver: driver, limit: Int64(limit))
    }

    public static func sortRows(
        _ rows: [[AnyJSONValue]],
        columnIndex: Int,
        ascending: Bool
    ) -> [[AnyJSONValue]] {
        let indices = enTlDbSortRowIndices(
            rowsJson: encodeJSONString(rows),
            columnIndex: Int64(columnIndex),
            ascending: ascending
        )
        return indices.compactMap { idx in
            let i = Int(idx)
            return i >= 0 && i < rows.count ? rows[i] : nil
        }
    }
}
