import Foundation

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
        switch self {
        case .null:
            return "NULL"
        case .bool(let v):
            return v ? "true" : "false"
        case .int(let v):
            return String(v)
        case .double(let v):
            if v.isFinite && v.rounded(.towardZero) == v && abs(v) < 1e15 {
                return String(format: "%.0f", v)
            }
            return String(v)
        case .string(let v):
            return v
        case .array(let arr):
            return Self.compactJSON(arr)
        case .object(let obj):
            return Self.compactJSON(obj)
        }
    }

    /// Raw value string for CSV export (null becomes empty string).
    public var csvString: String {
        if case .null = self { return "" }
        return displayString
    }

    private static func compactJSON<T: Encodable>(_ value: T) -> String {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        guard let data = try? encoder.encode(value),
              let str = String(data: data, encoding: .utf8)
        else { return "" }
        return str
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
        guard !columns.isEmpty else { return "" }
        var lines: [String] = []
        lines.reserveCapacity(rows.count + 1)
        lines.append(columns.map(escapeCSVField).joined(separator: ","))
        for row in rows {
            var fields: [String] = []
            fields.reserveCapacity(columns.count)
            for idx in 0..<columns.count {
                let raw = idx < row.count ? row[idx].csvString : ""
                fields.append(escapeCSVField(raw))
            }
            lines.append(fields.joined(separator: ","))
        }
        return lines.joined(separator: "\r\n")
    }

    private static func escapeCSVField(_ field: String) -> String {
        let needsQuotes = field.contains(",") || field.contains("\"") || field.contains("\n") || field.contains("\r")
        guard needsQuotes else { return field }
        let escaped = field.replacingOccurrences(of: "\"", with: "\"\"")
        return "\"\(escaped)\""
    }

    /// Formats tabular query results into a deterministic, pretty-printed JSON array of objects.
    public static func formatJSON(columns: [String], rows: [[AnyJSONValue]]) -> String {
        var objects: [[String: AnyJSONValue]] = []
        objects.reserveCapacity(rows.count)
        for row in rows {
            var obj: [String: AnyJSONValue] = [:]
            for (idx, col) in columns.enumerated() {
                obj[col] = idx < row.count ? row[idx] : .null
            }
            objects.append(obj)
        }
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        guard let data = try? encoder.encode(objects),
              let str = String(data: data, encoding: .utf8)
        else { return "[]" }
        return str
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
        var sections: [String] = []

        var header = "I'm working in Vesper Native Database Studio and need help analyzing or writing SQL."
        if let connection {
            var details: [String] = ["Driver: \(connection.driver)"]
            if !connection.databaseName.isEmpty { details.append("Database: \(connection.databaseName)") }
            if !connection.hostLabel.isEmpty { details.append("Host: \(connection.hostLabel)") }
            if connection.readOnlyForced || connection.readOnlyDefault { details.append("Mode: Read-Only") }
            header += "\n\n**Connection:** \(connection.name) (\(details.joined(separator: " · ")))"
        }
        sections.append(header)

        // Schema / DDL section
        let ddlBlock: String = {
            if !selectedTables.isEmpty {
                let parts = selectedTables.map { table -> String in
                    if !table.ddl.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                        return table.ddl.trimmingCharacters(in: .whitespacesAndNewlines)
                    }
                    let cols = table.columns.map { col -> String in
                        var pieces = ["  \(col.name) \(col.dataType)"]
                        if col.isPrimaryKey { pieces.append("PRIMARY KEY") }
                        if !col.nullable { pieces.append("NOT NULL") }
                        if col.isForeignKey && !col.referencesTable.isEmpty {
                            pieces.append("REFERENCES \(col.referencesTable)(\(col.referencesColumn))")
                        }
                        return pieces.joined(separator: " ")
                    }.joined(separator: ",\n")
                    return "CREATE TABLE \(table.qualifiedName) (\n\(cols)\n);"
                }
                return parts.joined(separator: "\n\n")
            }
            if let summary = schema?.summaryDDL.trimmingCharacters(in: .whitespacesAndNewlines), !summary.isEmpty {
                return String(summary.prefix(6000))
            }
            if let tables = schema?.tables, !tables.isEmpty {
                let compact = tables.prefix(30).map { t in
                    let cols = t.columns.prefix(12).map { "\($0.name): \($0.dataType)" }.joined(separator: ", ")
                    return "- \(t.qualifiedName) (\(cols))"
                }.joined(separator: "\n")
                return compact
            }
            return ""
        }()

        if !ddlBlock.isEmpty {
            sections.append("### Schema Context\n```sql\n\(ddlBlock)\n```")
        }

        let trimmedSQL = sql.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmedSQL.isEmpty {
            sections.append("### Current SQL\n```sql\n\(trimmedSQL)\n```")
        }

        if let lastError = lastError?.trimmingCharacters(in: .whitespacesAndNewlines), !lastError.isEmpty {
            sections.append("### Last Error\n```\n\(lastError)\n```")
        }

        if let explainPlan {
            var explainLines: [String] = [
                "Driver: \(explainPlan.driver) | Mode: \(explainPlan.analyze ? "EXPLAIN ANALYZE" : "EXPLAIN") | Total Time: \(formatDuration(ms: explainPlan.totalTimeMs)) | Total Cost: \(String(format: "%.2f", explainPlan.totalCost))"
            ]
            if !explainPlan.hints.isEmpty {
                explainLines.append("Hints:")
                for hint in explainPlan.hints {
                    explainLines.append("- \(hint)")
                }
            }
            let flat = flattenExplainTree(root: explainPlan.root)
            if !flat.isEmpty {
                explainLines.append("Plan Tree:")
                for row in flat.prefix(25) {
                    let indent = String(repeating: "  ", count: row.depth)
                    let rel = row.node.relationName.isEmpty ? "" : " on \(row.node.relationName)"
                    let pct = String(format: "%.1f%%", row.node.sharePct)
                    explainLines.append("\(indent)- \(row.node.nodeType)\(rel) (share: \(pct), cost: \(String(format: "%.1f", row.node.totalCost)), actual: \(Int(row.node.actualRows)) rows / plan: \(Int(row.node.planRows)))")
                }
            }
            sections.append("### Execution Plan\n```\n\(explainLines.joined(separator: "\n"))\n```")
        }

        sections.append("Please help me review, optimize, or extend this query.")
        return sections.joined(separator: "\n\n")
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

        let sortedTables = tables.sorted { lhs, rhs in
            lhs.qualifiedName.localizedCaseInsensitiveCompare(rhs.qualifiedName) == .orderedAscending
        }
        var tableById: [String: DBTableSchema] = [:]
        var tableByShortName: [String: String] = [:]
        for t in sortedTables {
            tableById[t.qualifiedName] = t
            if tableByShortName[t.name] == nil {
                tableByShortName[t.name] = t.qualifiedName
            }
        }

        func resolveTableId(schema: String, name: String) -> String? {
            let qualified = schema.isEmpty ? name : "\(schema).\(name)"
            if tableById[qualified] != nil { return qualified }
            if tableById[name] != nil { return name }
            return tableByShortName[name]
        }

        // Build undirected adjacency list for clustering
        var adjacency: [String: Set<String>] = [:]
        for t in sortedTables {
            adjacency[t.qualifiedName] = []
        }
        for fk in foreignKeys {
            guard let fromId = resolveTableId(schema: fk.fromSchema, name: fk.fromTable),
                  let toId = resolveTableId(schema: fk.toSchema, name: fk.toTable),
                  fromId != toId
            else { continue }
            adjacency[fromId, default: []].insert(toId)
            adjacency[toId, default: []].insert(fromId)
        }

        // Find connected components
        var visited: Set<String> = []
        var connectedClusters: [[String]] = []
        var isolatedIds: [String] = []

        for t in sortedTables {
            let startId = t.qualifiedName
            guard !visited.contains(startId) else { continue }
            if (adjacency[startId]?.isEmpty ?? true) {
                visited.insert(startId)
                isolatedIds.append(startId)
                continue
            }

            // Collect component
            var component: [String] = []
            var queue: [String] = [startId]
            visited.insert(startId)
            while !queue.isEmpty {
                let current = queue.removeFirst()
                component.append(current)
                let neighbors = (adjacency[current] ?? []).sorted()
                for n in neighbors where !visited.contains(n) {
                    visited.insert(n)
                    queue.append(n)
                }
            }

            // Order component via BFS starting from the highest-degree hub (tie-break alphabetically)
            let hub = component.max { a, b in
                let da = adjacency[a]?.count ?? 0
                let db = adjacency[b]?.count ?? 0
                if da != db { return da < db }
                return a > b
            } ?? startId

            var ordered: [String] = []
            var bfsSeen: Set<String> = [hub]
            var bfsQueue: [String] = [hub]
            while !bfsQueue.isEmpty {
                let current = bfsQueue.removeFirst()
                ordered.append(current)
                let neighbors = (adjacency[current] ?? [])
                    .sorted { a, b in
                        let da = adjacency[a]?.count ?? 0
                        let db = adjacency[b]?.count ?? 0
                        if da != db { return da > db }
                        return a < b
                    }
                for n in neighbors where !bfsSeen.contains(n) {
                    bfsSeen.insert(n)
                    bfsQueue.append(n)
                }
            }
            connectedClusters.append(ordered)
        }

        // Sort connected clusters by descending size, then alphabetically by first table
        connectedClusters.sort { lhs, rhs in
            if lhs.count != rhs.count { return lhs.count > rhs.count }
            return (lhs.first ?? "") < (rhs.first ?? "")
        }

        if !isolatedIds.isEmpty {
            connectedClusters.append(isolatedIds)
        }

        func cardHeight(for table: DBTableSchema) -> Double {
            let visibleCols = min(table.columns.count, erdMaxVisibleColumns)
            let hasOverflow = table.columns.count > erdMaxVisibleColumns
            let base = erdHeaderHeight + Double(max(1, visibleCols)) * erdRowHeight + 12
            return hasOverflow ? base + erdFooterHeight : base
        }

        var frames: [ERDCardFrame] = []
        var framesById: [String: ERDCardFrame] = [:]
        var cursorY: Double = erdPadding
        var maxCanvasX: Double = 800

        for (clusterIdx, clusterIds) in connectedClusters.enumerated() {
            let count = clusterIds.count
            // Pick a balanced column count for the cluster grid
            let cols: Int = {
                if count <= 3 { return count }
                if count <= 6 { return 3 }
                if count <= 16 { return 4 }
                if count <= 35 { return 5 }
                return 6
            }()

            let rowCount = (count + cols - 1) / cols
            var rowY = cursorY

            for r in 0..<rowCount {
                var rowMaxHeight: Double = 0
                let startIndex = r * cols
                let endIndex = min(startIndex + cols, count)
                for idx in startIndex..<endIndex {
                    let id = clusterIds[idx]
                    guard let table = tableById[id] else { continue }
                    let h = cardHeight(for: table)
                    rowMaxHeight = max(rowMaxHeight, h)
                }

                for idx in startIndex..<endIndex {
                    let c = idx - startIndex
                    let id = clusterIds[idx]
                    guard let table = tableById[id] else { continue }
                    let h = cardHeight(for: table)
                    let x = erdPadding + Double(c) * (erdCardWidth + erdHorizontalGap)
                    let frame = ERDCardFrame(
                        id: id,
                        table: table,
                        x: x,
                        y: rowY,
                        width: erdCardWidth,
                        height: h,
                        clusterIndex: clusterIdx
                    )
                    frames.append(frame)
                    framesById[id] = frame
                    maxCanvasX = max(maxCanvasX, frame.maxX + erdPadding)
                }

                rowY += rowMaxHeight + erdVerticalGap
            }

            cursorY = rowY - erdVerticalGap + erdClusterGap
        }

        let maxCanvasY = max(600, (frames.map(\.maxY).max() ?? 0) + erdPadding)
        return ERDLayoutResult(
            frames: frames,
            framesById: framesById,
            canvasWidth: maxCanvasX,
            canvasHeight: maxCanvasY
        )
    }

    // MARK: EXPLAIN Tree Flattening & Severity

    /// Flattens a recursive `DBExplainNode` tree into an ordered list of display rows
    /// with depth, parent references, and tree-connector flags.
    public static func flattenExplainTree(root: DBExplainNode?) -> [ExplainFlatRow] {
        guard let root else { return [] }
        var result: [ExplainFlatRow] = []

        func walk(
            node: DBExplainNode,
            depth: Int,
            pathId: String,
            parentId: String?,
            isLastChild: Bool,
            ancestors: [Bool]
        ) {
            let skew = rowSkewRatio(planRows: node.planRows, actualRows: node.actualRows)
            let severity = explainSeverity(for: node)
            result.append(
                ExplainFlatRow(
                    id: pathId,
                    node: node,
                    depth: depth,
                    parentId: parentId,
                    isLastChild: isLastChild,
                    ancestorHasMoreSiblings: ancestors,
                    severity: severity,
                    rowSkewRatio: skew
                )
            )
            let nextAncestors = depth == 0 ? [] : (ancestors + [!isLastChild])
            for (idx, child) in node.children.enumerated() {
                let childIsLast = idx == node.children.count - 1
                walk(
                    node: child,
                    depth: depth + 1,
                    pathId: "\(pathId).\(idx)",
                    parentId: pathId,
                    isLastChild: childIsLast,
                    ancestors: nextAncestors
                )
            }
        }

        walk(node: root, depth: 0, pathId: "0", parentId: nil, isLastChild: true, ancestors: [])
        return result
    }

    /// Computes the factor between actual and planned rows when both are positive and skewed.
    public static func rowSkewRatio(planRows: Double, actualRows: Double) -> Double? {
        guard planRows > 0, actualRows > 0 else { return nil }
        let ratio = max(actualRows / planRows, planRows / actualRows)
        return ratio >= 2.0 ? ratio : nil
    }

    /// Classifies an EXPLAIN node's performance severity for visual highlighting.
    public static func explainSeverity(for node: DBExplainNode) -> ExplainSeverity {
        let lowerType = node.nodeType.lowercased()
        let hasWarnings = !node.warnings.isEmpty
        let skew = rowSkewRatio(planRows: node.planRows, actualRows: node.actualRows) ?? 1.0

        if node.sharePct >= 50.0 && (lowerType.contains("seq scan") || lowerType.contains("scan table") || skew >= 10.0) {
            return .critical
        }
        if hasWarnings && (node.sharePct >= 35.0 || skew >= 10.0) {
            return .critical
        }
        if hasWarnings || lowerType.contains("seq scan") || lowerType.contains("scan table") || skew >= 5.0 || node.sharePct >= 35.0 {
            return .warning
        }
        return .normal
    }

    // MARK: Formatting & Query Helpers

    public static func formatRowEstimate(_ count: Int64) -> String {
        guard count >= 0 else { return "0" }
        if count >= 1_000_000 {
            return String(format: "%.1fM", Double(count) / 1_000_000.0)
        }
        if count >= 1_000 {
            return String(format: "%.1fk", Double(count) / 1_000.0)
        }
        return "\(count)"
    }

    public static func formatDuration(ms: Int64) -> String {
        if ms < 1000 { return "\(ms)ms" }
        return String(format: "%.2fs", Double(ms) / 1000.0)
    }

    public static func formatDuration(ms: Double) -> String {
        guard ms.isFinite else { return "0ms" }
        if ms < 1.0 { return String(format: "%.2fms", ms) }
        if ms < 1000.0 { return String(format: "%.1fms", ms) }
        return String(format: "%.2fs", ms / 1000.0)
    }

    public static func formatBytes(_ bytes: Int64) -> String {
        guard bytes > 0 else { return "" }
        let kb = Double(bytes) / 1024.0
        if kb < 1024.0 { return String(format: "%.0f KB", max(1, kb)) }
        let mb = kb / 1024.0
        if mb < 1024.0 { return String(format: "%.1f MB", mb) }
        return String(format: "%.2f GB", mb / 1024.0)
    }

    public static func generateSelectSQL(table: DBTableSchema, driver: String, limit: Int = 100) -> String {
        let quote: (String) -> String = { ident in
            let escaped = ident.replacingOccurrences(of: "\"", with: "\"\"")
            return "\"\(escaped)\""
        }
        let target: String
        if driver.lowercased() == "sqlite" || table.schema.isEmpty || table.schema == "main" {
            target = quote(table.name)
        } else {
            target = "\(quote(table.schema)).\(quote(table.name))"
        }
        return "SELECT *\nFROM \(target)\nLIMIT \(max(1, limit));"
    }

    public static func sortRows(
        _ rows: [[AnyJSONValue]],
        columnIndex: Int,
        ascending: Bool
    ) -> [[AnyJSONValue]] {
        guard columnIndex >= 0 else { return rows }
        return rows.sorted { lhs, rhs in
            let a = columnIndex < lhs.count ? lhs[columnIndex] : .null
            let b = columnIndex < rhs.count ? rhs[columnIndex] : .null
            if a.isNull && b.isNull { return false }
            if a.isNull { return false } // Always push NULLs to bottom
            if b.isNull { return true }
            if let na = a.numericValue, let nb = b.numericValue {
                return ascending ? (na < nb) : (na > nb)
            }
            let cmp = a.displayString.localizedStandardCompare(b.displayString)
            return ascending ? (cmp == .orderedAscending) : (cmp == .orderedDescending)
        }
    }
}
