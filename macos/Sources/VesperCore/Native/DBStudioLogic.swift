import Foundation
import VesperClient

// MARK: - Wire DTOs

fileprivate struct DBCellReq: Encodable {
    let value: AnyJSONValue
}

fileprivate struct DBCellResp: Decodable {
    let displayString: String
    let csvString: String
    let isNull: Bool
    let isNumeric: Bool
}

fileprivate struct DBTableDataReq: Encodable {
    let columns: [String]
    let rows: [[AnyJSONValue]]
}

fileprivate struct DBStringResp: Decodable {
    let value: String
}

fileprivate struct DBOptFloatResp: Decodable {
    let value: Double?
}

fileprivate struct DBIntReq: Encodable {
    let value: Int64
}

fileprivate struct DBFloatReq: Encodable {
    let value: Double
}

fileprivate struct DBPersonaPromptReq: Encodable {
    let connection: DBConnection?
    let schema: DBSchemaGraph?
    let selectedTables: [DBTableSchema]
    let sql: String
    let lastError: String?
    let explainPlan: DBExplainPlan?
}

fileprivate struct DBErdLayoutReq: Encodable {
    let tables: [DBTableSchema]
    let foreignKeys: [DBForeignKeyEdge]
}

fileprivate struct DBErdFrameWire: Decodable {
    let id: String
    let x: Double
    let y: Double
    let width: Double
    let height: Double
    let clusterIndex: Int
}

fileprivate struct DBErdLayoutWire: Decodable {
    let frames: [DBErdFrameWire]
    let canvasWidth: Double
    let canvasHeight: Double
}

fileprivate struct DBExplainTreeReq: Encodable {
    let root: DBExplainNode?
}

fileprivate struct DBExplainFlatRowWire: Decodable {
    let id: String
    let node: DBExplainNode
    let depth: Int
    let parentId: String?
    let isLastChild: Bool
    let ancestorHasMoreSiblings: [Bool]
    let severity: String
    let rowSkewRatio: Double?
}

fileprivate struct DBExplainTreeResp: Decodable {
    let rows: [DBExplainFlatRowWire]
}

fileprivate struct DBSkewReq: Encodable {
    let planRows: Double
    let actualRows: Double
}

fileprivate struct DBExplainNodeReq: Encodable {
    let node: DBExplainNode
}

fileprivate struct DBSelectSqlReq: Encodable {
    let schema: String
    let name: String
    let driver: String
    let limit: Int
}

fileprivate struct DBSortRowsReq: Encodable {
    let rows: [[AnyJSONValue]]
    let columnIndex: Int
    let ascending: Bool
}

fileprivate struct DBRowsResp: Decodable {
    let rows: [[AnyJSONValue]]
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
        let json = enToolsCall(op: "db.format_cell", inputJson: RustBridge.encode(DBCellReq(value: self)))
        return RustBridge.decode(DBCellResp.self, from: json)?.displayString ?? ""
    }

    /// Raw value string for CSV export (null becomes empty string).
    public var csvString: String {
        if case .double(let v) = self, !v.isFinite {
            return String(v)
        }
        let json = enToolsCall(op: "db.format_cell", inputJson: RustBridge.encode(DBCellReq(value: self)))
        return RustBridge.decode(DBCellResp.self, from: json)?.csvString ?? ""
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

public enum ExplainSeverity: String, Sendable, Equatable, Hashable {
    case normal
    case warning
    case critical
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

    // MARK: CSV & JSON Formatting

    /// Formats tabular query results into an RFC 4180 compliant CSV string.
    public static func formatCSV(columns: [String], rows: [[AnyJSONValue]]) -> String {
        let json = enToolsCall(
            op: "db.format_csv",
            inputJson: RustBridge.encode(DBTableDataReq(columns: columns, rows: rows))
        )
        return RustBridge.decode(DBStringResp.self, from: json)?.value ?? ""
    }

    /// Formats tabular query results into a deterministic, pretty-printed JSON array of objects.
    public static func formatJSON(columns: [String], rows: [[AnyJSONValue]]) -> String {
        let json = enToolsCall(
            op: "db.format_json",
            inputJson: RustBridge.encode(DBTableDataReq(columns: columns, rows: rows))
        )
        return RustBridge.decode(DBStringResp.self, from: json)?.value ?? "[]"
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
        let req = DBPersonaPromptReq(
            connection: connection,
            schema: schema,
            selectedTables: selectedTables,
            sql: sql,
            lastError: lastError,
            explainPlan: explainPlan
        )
        let json = enToolsCall(op: "db.build_persona_schema_prompt", inputJson: RustBridge.encode(req))
        return RustBridge.decode(DBStringResp.self, from: json)?.value ?? ""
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
        let json = enToolsCall(
            op: "db.layout_erd",
            inputJson: RustBridge.encode(DBErdLayoutReq(tables: tables, foreignKeys: foreignKeys))
        )
        guard let wire = RustBridge.decode(DBErdLayoutWire.self, from: json) else {
            return ERDLayoutResult(frames: [], framesById: [:], canvasWidth: 800, canvasHeight: 600)
        }
        var frames: [ERDCardFrame] = []
        var framesById: [String: ERDCardFrame] = [:]
        frames.reserveCapacity(wire.frames.count)
        for item in wire.frames {
            guard let table = tableById[item.id] else { continue }
            let frame = ERDCardFrame(
                id: item.id,
                table: table,
                x: item.x,
                y: item.y,
                width: item.width,
                height: item.height,
                clusterIndex: item.clusterIndex
            )
            frames.append(frame)
            framesById[item.id] = frame
        }
        return ERDLayoutResult(
            frames: frames,
            framesById: framesById,
            canvasWidth: wire.canvasWidth,
            canvasHeight: wire.canvasHeight
        )
    }

    // MARK: EXPLAIN Tree Flattening & Severity

    /// Flattens a recursive `DBExplainNode` tree into an ordered list of display rows
    /// with depth, parent references, and tree-connector flags.
    public static func flattenExplainTree(root: DBExplainNode?) -> [ExplainFlatRow] {
        guard let root else { return [] }
        let json = enToolsCall(
            op: "db.flatten_explain_tree",
            inputJson: RustBridge.encode(DBExplainTreeReq(root: root))
        )
        guard let resp = RustBridge.decode(DBExplainTreeResp.self, from: json) else { return [] }
        return resp.rows.map { row in
            ExplainFlatRow(
                id: row.id,
                node: row.node,
                depth: row.depth,
                parentId: row.parentId,
                isLastChild: row.isLastChild,
                ancestorHasMoreSiblings: row.ancestorHasMoreSiblings,
                severity: ExplainSeverity(rawValue: row.severity) ?? .normal,
                rowSkewRatio: row.rowSkewRatio
            )
        }
    }

    /// Computes the factor between actual and planned rows when both are positive and skewed.
    public static func rowSkewRatio(planRows: Double, actualRows: Double) -> Double? {
        guard planRows.isFinite, actualRows.isFinite else { return nil }
        let json = enToolsCall(
            op: "db.row_skew_ratio",
            inputJson: RustBridge.encode(DBSkewReq(planRows: planRows, actualRows: actualRows))
        )
        return RustBridge.decode(DBOptFloatResp.self, from: json)?.value
    }

    /// Classifies an EXPLAIN node's performance severity for visual highlighting.
    public static func explainSeverity(for node: DBExplainNode) -> ExplainSeverity {
        let json = enToolsCall(
            op: "db.explain_severity",
            inputJson: RustBridge.encode(DBExplainNodeReq(node: node))
        )
        let raw = RustBridge.decode(DBStringResp.self, from: json)?.value ?? "normal"
        return ExplainSeverity(rawValue: raw) ?? .normal
    }

    // MARK: Formatting & Query Helpers

    public static func formatRowEstimate(_ count: Int64) -> String {
        let json = enToolsCall(
            op: "db.format_row_estimate",
            inputJson: RustBridge.encode(DBIntReq(value: count))
        )
        return RustBridge.decode(DBStringResp.self, from: json)?.value ?? "0"
    }

    public static func formatDuration(ms: Int64) -> String {
        let json = enToolsCall(
            op: "db.format_duration_int",
            inputJson: RustBridge.encode(DBIntReq(value: ms))
        )
        return RustBridge.decode(DBStringResp.self, from: json)?.value ?? "\(ms)ms"
    }

    public static func formatDuration(ms: Double) -> String {
        guard ms.isFinite else { return "0ms" }
        let json = enToolsCall(
            op: "db.format_duration_double",
            inputJson: RustBridge.encode(DBFloatReq(value: ms))
        )
        return RustBridge.decode(DBStringResp.self, from: json)?.value ?? "0ms"
    }

    public static func formatBytes(_ bytes: Int64) -> String {
        let json = enToolsCall(
            op: "db.format_bytes",
            inputJson: RustBridge.encode(DBIntReq(value: bytes))
        )
        return RustBridge.decode(DBStringResp.self, from: json)?.value ?? ""
    }

    public static func generateSelectSQL(table: DBTableSchema, driver: String, limit: Int = 100) -> String {
        let req = DBSelectSqlReq(schema: table.schema, name: table.name, driver: driver, limit: limit)
        let json = enToolsCall(op: "db.generate_select_sql", inputJson: RustBridge.encode(req))
        return RustBridge.decode(DBStringResp.self, from: json)?.value ?? ""
    }

    public static func sortRows(
        _ rows: [[AnyJSONValue]],
        columnIndex: Int,
        ascending: Bool
    ) -> [[AnyJSONValue]] {
        let req = DBSortRowsReq(rows: rows, columnIndex: columnIndex, ascending: ascending)
        let json = enToolsCall(op: "db.sort_rows", inputJson: RustBridge.encode(req))
        return RustBridge.decode(DBRowsResp.self, from: json)?.rows ?? rows
    }
}
