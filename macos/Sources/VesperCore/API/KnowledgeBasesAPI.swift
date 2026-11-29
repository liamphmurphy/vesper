import Foundation

// MARK: - Knowledge Bases Models

/// Dynamic JSON value for Knowledge Base properties, filters, and computed cells.
public typealias KnowledgeBaseValue = JSONValue

public enum KnowledgeBaseViewType: String, Codable, Sendable, CaseIterable, Hashable {
    case table
    case board
    case gallery

    public var label: String {
        switch self {
        case .table: return "Table"
        case .board: return "Board"
        case .gallery: return "Gallery"
        }
    }

    public var sfSymbol: String {
        switch self {
        case .table: return "tablecells"
        case .board: return "rectangle.split.3x1"
        case .gallery: return "square.grid.2x2"
        }
    }
}

public struct KnowledgeBaseFilter: Codable, Sendable, Equatable, Hashable {
    public var field: String
    public var op: String
    public var value: KnowledgeBaseValue?

    public init(field: String, op: String, value: KnowledgeBaseValue? = nil) {
        self.field = field
        self.op = op
        self.value = value
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        field = try c.decodeIfPresent(String.self, forKey: .field) ?? ""
        op = try c.decodeIfPresent(String.self, forKey: .op) ?? "eq"
        value = try c.decodeIfPresent(KnowledgeBaseValue.self, forKey: .value)
    }

    enum CodingKeys: String, CodingKey {
        case field, op, value
    }
}

public struct KnowledgeBaseSort: Codable, Sendable, Equatable, Hashable {
    public var field: String
    public var dir: String

    public init(field: String, dir: String = "asc") {
        self.field = field
        self.dir = dir
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        field = try c.decodeIfPresent(String.self, forKey: .field) ?? "title"
        dir = try c.decodeIfPresent(String.self, forKey: .dir) ?? "asc"
    }

    enum CodingKeys: String, CodingKey {
        case field, dir
    }
}

public struct KnowledgeBaseColumn: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { key }
    public var key: String
    public var label: String
    public var type: String
    public var formula: String?
    public var width: Int?
    public var hidden: Bool?

    public init(
        key: String,
        label: String,
        type: String = "text",
        formula: String? = nil,
        width: Int? = nil,
        hidden: Bool? = nil
    ) {
        self.key = key
        self.label = label
        self.type = type
        self.formula = formula
        self.width = width
        self.hidden = hidden
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        key = try c.decodeIfPresent(String.self, forKey: .key) ?? ""
        label = try c.decodeIfPresent(String.self, forKey: .label) ?? key
        type = try c.decodeIfPresent(String.self, forKey: .type) ?? "text"
        formula = try c.decodeIfPresent(String.self, forKey: .formula)
        width = try c.decodeIfPresent(Int.self, forKey: .width)
        hidden = try c.decodeIfPresent(Bool.self, forKey: .hidden)
    }

    enum CodingKeys: String, CodingKey {
        case key, label, type, formula, width, hidden
    }
}

public struct KnowledgeBaseSpec: Codable, Sendable, Equatable, Hashable {
    public var folder: String?
    public var tag: String?
    public var audience: String?
    public var text: String?
    public var kind: String?
    public var includeAgent: Bool?
    public var view: KnowledgeBaseViewType?
    public var filters: [KnowledgeBaseFilter]?
    public var sort: [KnowledgeBaseSort]?
    public var columns: [KnowledgeBaseColumn]?
    public var groupBy: String?
    public var boardColumns: [String]?
    public var coverProperty: String?
    public var limit: Int?

    enum CodingKeys: String, CodingKey {
        case folder, tag, audience, text, kind, view, filters, sort, columns, limit
        case includeAgent = "include_agent"
        case groupBy = "group_by"
        case boardColumns = "board_columns"
        case coverProperty = "cover_property"
    }

    public init(
        folder: String? = nil,
        tag: String? = nil,
        audience: String? = nil,
        text: String? = nil,
        kind: String? = nil,
        includeAgent: Bool? = nil,
        view: KnowledgeBaseViewType? = nil,
        filters: [KnowledgeBaseFilter]? = nil,
        sort: [KnowledgeBaseSort]? = nil,
        columns: [KnowledgeBaseColumn]? = nil,
        groupBy: String? = nil,
        boardColumns: [String]? = nil,
        coverProperty: String? = nil,
        limit: Int? = nil
    ) {
        self.folder = folder
        self.tag = tag
        self.audience = audience
        self.text = text
        self.kind = kind
        self.includeAgent = includeAgent
        self.view = view
        self.filters = filters
        self.sort = sort
        self.columns = columns
        self.groupBy = groupBy
        self.boardColumns = boardColumns
        self.coverProperty = coverProperty
        self.limit = limit
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        folder = try c.decodeIfPresent(String.self, forKey: .folder)
        tag = try c.decodeIfPresent(String.self, forKey: .tag)
        audience = try c.decodeIfPresent(String.self, forKey: .audience)
        text = try c.decodeIfPresent(String.self, forKey: .text)
        kind = try c.decodeIfPresent(String.self, forKey: .kind)
        includeAgent = try c.decodeIfPresent(Bool.self, forKey: .includeAgent)
        if let rawView = try c.decodeIfPresent(String.self, forKey: .view) {
            view = KnowledgeBaseViewType(rawValue: rawView)
        } else {
            view = nil
        }
        filters = try c.decodeIfPresent([KnowledgeBaseFilter].self, forKey: .filters)
        sort = try c.decodeIfPresent([KnowledgeBaseSort].self, forKey: .sort)
        columns = try c.decodeIfPresent([KnowledgeBaseColumn].self, forKey: .columns)
        groupBy = try c.decodeIfPresent(String.self, forKey: .groupBy)
        boardColumns = try c.decodeIfPresent([String].self, forKey: .boardColumns)
        coverProperty = try c.decodeIfPresent(String.self, forKey: .coverProperty)
        limit = try c.decodeIfPresent(Int.self, forKey: .limit)
    }
}

public struct KnowledgeBase: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var name: String
    public var description: String
    public var folder: String
    public var viewType: KnowledgeBaseViewType
    public var spec: KnowledgeBaseSpec
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, name, description, folder, spec
        case viewType = "view_type"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        name: String,
        description: String = "",
        folder: String = "",
        viewType: KnowledgeBaseViewType = .table,
        spec: KnowledgeBaseSpec = KnowledgeBaseSpec(),
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.name = name
        self.description = description
        self.folder = folder
        self.viewType = viewType
        self.spec = spec
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        description = try c.decodeIfPresent(String.self, forKey: .description) ?? ""
        folder = try c.decodeIfPresent(String.self, forKey: .folder) ?? ""
        let rawView = try c.decodeIfPresent(String.self, forKey: .viewType) ?? "table"
        viewType = KnowledgeBaseViewType(rawValue: rawView) ?? .table
        spec = try c.decodeIfPresent(KnowledgeBaseSpec.self, forKey: .spec) ?? KnowledgeBaseSpec()
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

public struct KnowledgeBaseRow: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var title: String
    public var path: String
    public var folder: String
    public var audience: String
    public var summary: String
    public var kind: String
    public var properties: [String: KnowledgeBaseValue]
    public var computed: [String: KnowledgeBaseValue]
    public var tags: [String]
    public var wordCount: Int
    public var pending: Int
    public var unresolved: Int
    public var coverUrl: String?
    public var updatedAt: String
    public var versionId: String?

    enum CodingKeys: String, CodingKey {
        case id, title, path, folder, audience, summary, kind, properties, computed, tags, pending, unresolved
        case wordCount = "word_count"
        case coverUrl = "cover_url"
        case updatedAt = "updated_at"
        case versionId = "version_id"
    }

    public init(
        id: String,
        title: String,
        path: String = "",
        folder: String = "",
        audience: String = "private",
        summary: String = "",
        kind: String = "document",
        properties: [String: KnowledgeBaseValue] = [:],
        computed: [String: KnowledgeBaseValue] = [:],
        tags: [String] = [],
        wordCount: Int = 0,
        pending: Int = 0,
        unresolved: Int = 0,
        coverUrl: String? = nil,
        updatedAt: String = "",
        versionId: String? = nil
    ) {
        self.id = id
        self.title = title
        self.path = path
        self.folder = folder
        self.audience = audience
        self.summary = summary
        self.kind = kind
        self.properties = properties
        self.computed = computed
        self.tags = tags
        self.wordCount = wordCount
        self.pending = pending
        self.unresolved = unresolved
        self.coverUrl = coverUrl
        self.updatedAt = updatedAt
        self.versionId = versionId
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        path = try c.decodeIfPresent(String.self, forKey: .path) ?? ""
        folder = try c.decodeIfPresent(String.self, forKey: .folder) ?? ""
        audience = try c.decodeIfPresent(String.self, forKey: .audience) ?? "private"
        summary = try c.decodeIfPresent(String.self, forKey: .summary) ?? ""
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? "document"
        properties = try c.decodeIfPresent([String: KnowledgeBaseValue].self, forKey: .properties) ?? [:]
        computed = try c.decodeIfPresent([String: KnowledgeBaseValue].self, forKey: .computed) ?? [:]
        tags = try c.decodeIfPresent([String].self, forKey: .tags) ?? []
        wordCount = try c.decodeIfPresent(Int.self, forKey: .wordCount) ?? 0
        pending = try c.decodeIfPresent(Int.self, forKey: .pending) ?? 0
        unresolved = try c.decodeIfPresent(Int.self, forKey: .unresolved) ?? 0
        coverUrl = try c.decodeIfPresent(String.self, forKey: .coverUrl)
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
        versionId = try c.decodeIfPresent(String.self, forKey: .versionId)
    }
}

public struct KnowledgeBaseBoardGroup: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { key }
    public var key: String
    public var label: String
    public var count: Int
    public var rows: [KnowledgeBaseRow]

    public init(key: String, label: String, count: Int? = nil, rows: [KnowledgeBaseRow] = []) {
        self.key = key
        self.label = label
        self.count = count ?? rows.count
        self.rows = rows
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        key = try c.decodeIfPresent(String.self, forKey: .key) ?? ""
        label = try c.decodeIfPresent(String.self, forKey: .label) ?? (key.isEmpty ? "Uncategorized" : key)
        rows = try c.decodeIfPresent([KnowledgeBaseRow].self, forKey: .rows) ?? []
        count = try c.decodeIfPresent(Int.self, forKey: .count) ?? rows.count
    }

    enum CodingKeys: String, CodingKey {
        case key, label, count, rows
    }
}

public struct KnowledgeBaseQueryResult: Codable, Sendable, Equatable, Hashable {
    public var baseId: String?
    public var name: String?
    public var viewType: KnowledgeBaseViewType
    public var spec: KnowledgeBaseSpec
    public var columns: [KnowledgeBaseColumn]
    public var discoveredProperties: [String]
    public var rows: [KnowledgeBaseRow]
    public var groups: [KnowledgeBaseBoardGroup]
    public var total: Int
    public var hasMore: Bool

    enum CodingKeys: String, CodingKey {
        case name, spec, columns, rows, groups, total
        case baseId = "base_id"
        case viewType = "view_type"
        case discoveredProperties = "discovered_properties"
        case hasMore = "has_more"
    }

    public init(
        baseId: String? = nil,
        name: String? = nil,
        viewType: KnowledgeBaseViewType = .table,
        spec: KnowledgeBaseSpec = KnowledgeBaseSpec(),
        columns: [KnowledgeBaseColumn] = [],
        discoveredProperties: [String] = [],
        rows: [KnowledgeBaseRow] = [],
        groups: [KnowledgeBaseBoardGroup] = [],
        total: Int? = nil,
        hasMore: Bool = false
    ) {
        self.baseId = baseId
        self.name = name
        self.viewType = viewType
        self.spec = spec
        self.columns = columns
        self.discoveredProperties = discoveredProperties
        self.rows = rows
        self.groups = groups
        self.total = total ?? rows.count
        self.hasMore = hasMore
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        baseId = try c.decodeIfPresent(String.self, forKey: .baseId)
        name = try c.decodeIfPresent(String.self, forKey: .name)
        let rawView = try c.decodeIfPresent(String.self, forKey: .viewType) ?? "table"
        viewType = KnowledgeBaseViewType(rawValue: rawView) ?? .table
        spec = try c.decodeIfPresent(KnowledgeBaseSpec.self, forKey: .spec) ?? KnowledgeBaseSpec()
        columns = try c.decodeIfPresent([KnowledgeBaseColumn].self, forKey: .columns) ?? []
        discoveredProperties = try c.decodeIfPresent([String].self, forKey: .discoveredProperties) ?? []
        rows = try c.decodeIfPresent([KnowledgeBaseRow].self, forKey: .rows) ?? []
        groups = try c.decodeIfPresent([KnowledgeBaseBoardGroup].self, forKey: .groups) ?? []
        total = try c.decodeIfPresent(Int.self, forKey: .total) ?? rows.count
        hasMore = try c.decodeIfPresent(Bool.self, forKey: .hasMore) ?? false
    }
}

// MARK: - Request & Response Wrappers

public struct KnowledgeBaseListResponse: Codable, Sendable, Equatable {
    public var bases: [KnowledgeBase]

    public init(bases: [KnowledgeBase] = []) {
        self.bases = bases
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        bases = try c.decodeIfPresent([KnowledgeBase].self, forKey: .bases) ?? []
    }

    enum CodingKeys: String, CodingKey {
        case bases
    }
}

public struct KnowledgeBaseInput: Codable, Sendable, Equatable {
    public var name: String
    public var description: String?
    public var folder: String?
    public var viewType: KnowledgeBaseViewType?
    public var spec: KnowledgeBaseSpec

    enum CodingKeys: String, CodingKey {
        case name, description, folder, spec
        case viewType = "view_type"
    }

    public init(
        name: String,
        description: String? = nil,
        folder: String? = nil,
        viewType: KnowledgeBaseViewType? = nil,
        spec: KnowledgeBaseSpec = KnowledgeBaseSpec()
    ) {
        self.name = name
        self.description = description
        self.folder = folder
        self.viewType = viewType
        self.spec = spec
    }
}

public struct KnowledgeBaseDeleteResponse: Codable, Sendable, Equatable {
    public var deleted: Bool

    public init(deleted: Bool = true) {
        self.deleted = deleted
    }
}

public struct KnowledgeBaseQueryBody: Codable, Sendable, Equatable {
    public var spec: KnowledgeBaseSpec?
    public var raw: String?

    public init(spec: KnowledgeBaseSpec? = nil, raw: String? = nil) {
        self.spec = spec
        self.raw = raw
    }
}

public struct KnowledgeBaseCellUpdate: Codable, Sendable, Equatable, Hashable {
    public var pageId: String
    public var set: [String: KnowledgeBaseValue]?
    public var unset: [String]?

    enum CodingKeys: String, CodingKey {
        case pageId = "page_id"
        case set, unset
    }

    public init(
        pageId: String,
        set: [String: KnowledgeBaseValue]? = nil,
        unset: [String]? = nil
    ) {
        self.pageId = pageId
        self.set = set
        self.unset = unset
    }
}

public struct KnowledgeBasePatchCellsBody: Codable, Sendable, Equatable {
    public var updates: [KnowledgeBaseCellUpdate]

    public init(updates: [KnowledgeBaseCellUpdate]) {
        self.updates = updates
    }
}

public struct KnowledgeBasePatchCellsResponse: Codable, Sendable, Equatable {
    public var updated: [KnowledgeBaseRow]

    public init(updated: [KnowledgeBaseRow] = []) {
        self.updated = updated
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        updated = try c.decodeIfPresent([KnowledgeBaseRow].self, forKey: .updated) ?? []
    }

    enum CodingKeys: String, CodingKey {
        case updated
    }
}

// MARK: - API Request Builders

public enum KnowledgeBasesAPI {
    public static let invalidation = QueryInvalidation(prefixes: [["knowledge"], ["wiki"], ["artifacts"]])

    /// GET /api/v1/knowledge/bases
    public static func listBases() -> APIRequest<KnowledgeBaseListResponse> {
        APIRequest(
            method: "GET",
            template: "/knowledge/bases",
            path: "/api/v1/knowledge/bases",
            decode: .json
        )
    }

    /// GET /api/v1/knowledge/bases/{id}
    public static func getBase(id: String) -> APIRequest<KnowledgeBase> {
        APIRequest(
            method: "GET",
            template: "/knowledge/bases/{id}",
            path: "/api/v1/knowledge/bases/\(APIPath.escape(id))",
            decode: .json
        )
    }

    /// POST /api/v1/knowledge/bases
    public static func createBase(_ input: KnowledgeBaseInput) -> APIRequest<KnowledgeBase> {
        APIRequest(
            method: "POST",
            template: "/knowledge/bases",
            path: "/api/v1/knowledge/bases",
            body: .json(input),
            decode: .json
        )
    }

    /// PUT /api/v1/knowledge/bases/{id}
    public static func updateBase(id: String, _ input: KnowledgeBaseInput) -> APIRequest<KnowledgeBase> {
        APIRequest(
            method: "PUT",
            template: "/knowledge/bases/{id}",
            path: "/api/v1/knowledge/bases/\(APIPath.escape(id))",
            body: .json(input),
            decode: .json
        )
    }

    /// DELETE /api/v1/knowledge/bases/{id}
    public static func deleteBase(id: String) -> APIRequest<KnowledgeBaseDeleteResponse> {
        APIRequest(
            method: "DELETE",
            template: "/knowledge/bases/{id}",
            path: "/api/v1/knowledge/bases/\(APIPath.escape(id))",
            decode: .json
        )
    }

    /// POST /api/v1/knowledge/bases/query
    public static func queryBase(
        spec: KnowledgeBaseSpec? = nil,
        raw: String? = nil
    ) -> APIRequest<KnowledgeBaseQueryResult> {
        APIRequest(
            method: "POST",
            template: "/knowledge/bases/query",
            path: "/api/v1/knowledge/bases/query",
            body: .json(KnowledgeBaseQueryBody(spec: spec, raw: raw)),
            decode: .json
        )
    }

    /// GET /api/v1/knowledge/bases/{id}/rows
    public static func getBaseRows(id: String) -> APIRequest<KnowledgeBaseQueryResult> {
        APIRequest(
            method: "GET",
            template: "/knowledge/bases/{id}/rows",
            path: "/api/v1/knowledge/bases/\(APIPath.escape(id))/rows",
            decode: .json
        )
    }

    /// PATCH /api/v1/knowledge/bases/cells
    public static func updateCells(_ updates: [KnowledgeBaseCellUpdate]) -> APIRequest<KnowledgeBasePatchCellsResponse> {
        APIRequest(
            method: "PATCH",
            template: "/knowledge/bases/cells",
            path: "/api/v1/knowledge/bases/cells",
            body: .json(KnowledgeBasePatchCellsBody(updates: updates)),
            decode: .json
        )
    }
}

// MARK: - Pure Domain Logic Helpers

public enum KnowledgeBaseLogic: Sendable {
    private static let readOnlyBuiltInKeys: Set<String> = [
        "title", "path", "folder", "audience", "summary", "kind",
        "word_count", "updated_at", "pending", "unresolved",
    ]

    /// Whether a column can be edited inline via `PATCH /api/v1/knowledge/bases/cells`.
    public static func isEditableColumn(_ column: KnowledgeBaseColumn) -> Bool {
        if column.type == "computed" { return false }
        return !readOnlyBuiltInKeys.contains(column.key)
    }

    /// Resolves the value of a column for a given row, checking built-in fields, computed values, and frontmatter properties.
    public static func cellValue(for row: KnowledgeBaseRow, column: KnowledgeBaseColumn) -> KnowledgeBaseValue? {
        if column.type == "computed", let comp = row.computed[column.key] {
            return comp
        }
        switch column.key {
        case "title": return .string(row.title)
        case "path": return .string(row.path)
        case "folder": return .string(row.folder)
        case "audience": return .string(row.audience)
        case "summary": return .string(row.summary)
        case "kind": return .string(row.kind)
        case "tags": return .array(row.tags.map { .string($0) })
        case "word_count": return .int(row.wordCount)
        case "pending": return .int(row.pending)
        case "unresolved": return .int(row.unresolved)
        case "updated_at": return .string(row.updatedAt)
        default:
            return row.computed[column.key] ?? row.properties[column.key]
        }
    }

    /// Formats a `KnowledgeBaseValue` into a clean display string for table cells and cards.
    public static func formatValue(_ value: KnowledgeBaseValue?) -> String {
        guard let value else { return "" }
        switch value {
        case .null:
            return ""
        case .bool(let b):
            return b ? "true" : "false"
        case .int(let i):
            return String(i)
        case .double(let d):
            if d.isFinite && d == d.rounded() && abs(d) < 1e15 {
                return String(Int(d))
            }
            return String(format: "%.2g", d) == String(d) ? String(d) : String(d)
        case .string(let s):
            return s
        case .array(let items):
            return items.map { formatValue($0) }.filter { !$0.isEmpty }.joined(separator: ", ")
        case .object(let dict):
            guard let data = try? JSONEncoder().encode(dict),
                  let text = String(data: data, encoding: .utf8) else { return "{}" }
            return text
        }
    }

    /// Extracts a numeric value from a `KnowledgeBaseValue` when possible.
    public static func numericValue(_ value: KnowledgeBaseValue?) -> Double? {
        guard let value else { return nil }
        switch value {
        case .int(let i): return Double(i)
        case .double(let d): return d
        case .string(let s): return Double(s.trimmingCharacters(in: .whitespacesAndNewlines))
        default: return nil
        }
    }

    /// Extracts a boolean value from a `KnowledgeBaseValue`.
    public static func boolValue(_ value: KnowledgeBaseValue?) -> Bool {
        guard let value else { return false }
        switch value {
        case .bool(let b): return b
        case .int(let i): return i != 0
        case .double(let d): return d != 0
        case .string(let s):
            switch s.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
            case "true", "yes", "1", "on": return true
            default: return false
            }
        default: return false
        }
    }

    /// Extracts a list of tag strings from a `KnowledgeBaseValue`.
    public static func tagValues(_ value: KnowledgeBaseValue?) -> [String] {
        guard let value else { return [] }
        switch value {
        case .array(let items):
            return items.compactMap { item -> String? in
                let s = formatValue(item).trimmingCharacters(in: .whitespacesAndNewlines)
                let cleaned = s.drop(while: { $0 == "#" })
                return cleaned.isEmpty ? nil : String(cleaned)
            }
        case .string(let s):
            return s.split(separator: ",").compactMap { part -> String? in
                let trimmed = part.trimmingCharacters(in: .whitespacesAndNewlines)
                let cleaned = trimmed.drop(while: { $0 == "#" })
                return cleaned.isEmpty ? nil : String(cleaned)
            }
        default:
            return []
        }
    }

    /// Extracts a 0...100 progress percentage for computed `target_pct` cells (if present).
    public static func targetPercentage(for row: KnowledgeBaseRow, columnKey: String = "target_pct") -> Double? {
        guard let raw = row.computed[columnKey] ?? row.properties[columnKey],
              let num = numericValue(raw),
              num.isFinite else {
            return nil
        }
        return max(0, min(100, num))
    }

    /// Parses user-entered inline edit text according to the column type.
    /// Returns `nil` when the input is blank (indicating the property should be unset).
    public static func parseEditValue(_ raw: String, columnType: String) -> KnowledgeBaseValue? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }

        switch columnType.lowercased() {
        case "checkbox", "bool", "boolean":
            switch trimmed.lowercased() {
            case "true", "yes", "1", "on", "x": return .bool(true)
            case "false", "no", "0", "off": return .bool(false)
            default: return .bool(false)
            }
        case "number", "int", "float":
            if let i = Int(trimmed) { return .int(i) }
            if let d = Double(trimmed) { return .double(d) }
            return .string(trimmed)
        case "tags":
            let tags = trimmed.split(separator: ",").compactMap { part -> String? in
                let t = part.trimmingCharacters(in: .whitespacesAndNewlines)
                let clean = t.drop(while: { $0 == "#" })
                return clean.isEmpty ? nil : String(clean)
            }
            guard !tags.isEmpty else { return nil }
            return .array(tags.map { .string($0) })
        case "date", "select":
            return .string(trimmed)
        default:
            if let i = Int(trimmed) { return .int(i) }
            if trimmed.contains("."), let d = Double(trimmed) { return .double(d) }
            switch trimmed.lowercased() {
            case "true": return .bool(true)
            case "false": return .bool(false)
            default: return .string(trimmed)
            }
        }
    }

    /// Client-side quick search across title, path, folder, summary, tags, and property values.
    public static func filterRows(_ rows: [KnowledgeBaseRow], query: String) -> [KnowledgeBaseRow] {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return rows }
        return rows.filter { row in
            if row.title.lowercased().contains(q) { return true }
            if row.path.lowercased().contains(q) { return true }
            if row.folder.lowercased().contains(q) { return true }
            if row.summary.lowercased().contains(q) { return true }
            if row.tags.contains(where: { $0.lowercased().contains(q) }) { return true }
            for value in row.properties.values {
                if formatValue(value).lowercased().contains(q) { return true }
            }
            return false
        }
    }

    /// Client-side quick search applied across Kanban board groups, preserving group lanes.
    public static func filterGroups(_ groups: [KnowledgeBaseBoardGroup], query: String) -> [KnowledgeBaseBoardGroup] {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !q.isEmpty else { return groups }
        return groups.map { group in
            let filtered = filterRows(group.rows, query: q)
            return KnowledgeBaseBoardGroup(key: group.key, label: group.label, count: filtered.count, rows: filtered)
        }
    }

    /// Sorts rows by a column key and direction (`asc` / `desc`).
    public static func sortRows(
        _ rows: [KnowledgeBaseRow],
        by sort: KnowledgeBaseSort,
        columns: [KnowledgeBaseColumn] = []
    ) -> [KnowledgeBaseRow] {
        let col = columns.first(where: { $0.key == sort.field })
            ?? KnowledgeBaseColumn(key: sort.field, label: sort.field)
        let ascending = sort.dir.lowercased() != "desc"
        return rows.sorted { lhs, rhs in
            let lv = cellValue(for: lhs, column: col)
            let rv = cellValue(for: rhs, column: col)
            if let ln = numericValue(lv), let rn = numericValue(rv), ln != rn {
                return ascending ? ln < rn : ln > rn
            }
            let ls = formatValue(lv)
            let rs = formatValue(rv)
            let cmp = ls.localizedStandardCompare(rs)
            if cmp != .orderedSame {
                return ascending ? cmp == .orderedAscending : cmp == .orderedDescending
            }
            return lhs.id < rhs.id
        }
    }

    /// Unique selectable values for a property across rows, plus any explicit `boardColumns`.
    public static func selectOptions(
        for key: String,
        in rows: [KnowledgeBaseRow],
        boardColumns: [String]? = nil
    ) -> [String] {
        var seen = Set<String>()
        var out: [String] = []
        for preset in boardColumns ?? [] {
            let trimmed = preset.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty && seen.insert(trimmed).inserted {
                out.append(trimmed)
            }
        }
        for row in rows {
            if let val = row.properties[key] {
                let text = formatValue(val).trimmingCharacters(in: .whitespacesAndNewlines)
                if !text.isEmpty && seen.insert(text).inserted {
                    out.append(text)
                }
            }
        }
        return out
    }

    /// Candidate `group_by` properties for Board view: `discoveredProperties` plus `"audience"` and `"folder"`.
    public static func groupByOptions(from result: KnowledgeBaseQueryResult) -> [String] {
        var seen = Set<String>()
        var out: [String] = []
        for prop in result.discoveredProperties {
            let trimmed = prop.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty && seen.insert(trimmed).inserted {
                out.append(trimmed)
            }
        }
        for builtin in ["audience", "folder"] {
            if seen.insert(builtin).inserted {
                out.append(builtin)
            }
        }
        return out
    }

    /// Optimistically updates a single frontmatter property on a row inside a `KnowledgeBaseQueryResult`.
    /// When `value == nil`, the property is removed. Also keeps `tags` and `groups` synchronized.
    public static func applyCellUpdate(
        to result: KnowledgeBaseQueryResult,
        pageId: String,
        key: String,
        value: KnowledgeBaseValue?
    ) -> KnowledgeBaseQueryResult {
        var next = result

        func mutateRow(_ row: inout KnowledgeBaseRow) {
            if let value, value != .null {
                row.properties[key] = value
            } else {
                row.properties.removeValue(forKey: key)
            }
            if key == "tags" {
                row.tags = tagValues(value)
            }
        }

        if let idx = next.rows.firstIndex(where: { $0.id == pageId }) {
            mutateRow(&next.rows[idx])
        }

        if let groupBy = next.spec.groupBy, !groupBy.isEmpty, groupBy == key {
            let targetKey = formatValue(value).trimmingCharacters(in: .whitespacesAndNewlines)
            return moveCard(in: next, rowId: pageId, toGroupKey: targetKey, groupByField: key)
        }

        for gIdx in next.groups.indices {
            if let rIdx = next.groups[gIdx].rows.firstIndex(where: { $0.id == pageId }) {
                mutateRow(&next.groups[gIdx].rows[rIdx])
            }
        }
        return next
    }

    /// Optimistically moves a Kanban card (`rowId`) to `targetGroupKey` and updates its `groupByField` property.
    /// Empty `targetGroupKey` unsets the property (moving the card to the uncategorized lane).
    public static func moveCard(
        in result: KnowledgeBaseQueryResult,
        rowId: String,
        toGroupKey targetGroupKey: String,
        groupByField: String
    ) -> KnowledgeBaseQueryResult {
        var next = result
        let cleanTarget = targetGroupKey.trimmingCharacters(in: .whitespacesAndNewlines)
        let isUnset = cleanTarget.isEmpty || cleanTarget == "__empty__"

        // Find the row from either rows or groups
        var movedRow: KnowledgeBaseRow?
        if let rowIdx = next.rows.firstIndex(where: { $0.id == rowId }) {
            if isUnset {
                next.rows[rowIdx].properties.removeValue(forKey: groupByField)
            } else {
                next.rows[rowIdx].properties[groupByField] = .string(cleanTarget)
            }
            movedRow = next.rows[rowIdx]
        }

        // Remove from any existing group lane
        for gIdx in next.groups.indices {
            if let rIdx = next.groups[gIdx].rows.firstIndex(where: { $0.id == rowId }) {
                var removed = next.groups[gIdx].rows.remove(at: rIdx)
                next.groups[gIdx].count = next.groups[gIdx].rows.count
                if movedRow == nil {
                    if isUnset {
                        removed.properties.removeValue(forKey: groupByField)
                    } else {
                        removed.properties[groupByField] = .string(cleanTarget)
                    }
                    movedRow = removed
                }
            }
        }

        guard let updatedRow = movedRow else { return next }

        // Insert into the destination lane (create it if it doesn't exist yet)
        let destKey = isUnset ? "" : cleanTarget
        if let destIdx = next.groups.firstIndex(where: {
            $0.key == destKey || (isUnset && ($0.key.isEmpty || $0.key == "__empty__"))
        }) {
            next.groups[destIdx].rows.append(updatedRow)
            next.groups[destIdx].count = next.groups[destIdx].rows.count
        } else {
            let label = isUnset ? "Uncategorized" : cleanTarget
            next.groups.append(KnowledgeBaseBoardGroup(key: destKey, label: label, count: 1, rows: [updatedRow]))
        }

        return next
    }

    /// Builds the `KnowledgeBaseCellUpdate` payload for moving a card to a Kanban lane.
    public static func cellUpdateForMove(
        rowId: String,
        toGroupKey targetGroupKey: String,
        groupByField: String
    ) -> KnowledgeBaseCellUpdate {
        let cleanTarget = targetGroupKey.trimmingCharacters(in: .whitespacesAndNewlines)
        if cleanTarget.isEmpty || cleanTarget == "__empty__" {
            return KnowledgeBaseCellUpdate(pageId: rowId, set: nil, unset: [groupByField])
        }
        return KnowledgeBaseCellUpdate(pageId: rowId, set: [groupByField: .string(cleanTarget)], unset: nil)
    }
}
