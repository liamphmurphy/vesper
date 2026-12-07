import Foundation
import VesperClient

private enum KnowledgeBasesRust {
    struct ViewTypeReq: Encodable { let view_type: String }
    struct ViewTypeMetaResp: Decodable { let label: String; let sf_symbol: String }
    struct BasePathReq: Encodable { let route: String; let id: String? }
    struct ColumnReq: Encodable { let column: KnowledgeBaseColumn }
    struct CellValueReq: Encodable { let row: KnowledgeBaseRow; let column: KnowledgeBaseColumn }
    struct ValueReq: Encodable { let value: KnowledgeBaseValue? }
    struct TargetPctReq: Encodable { let row: KnowledgeBaseRow; let column_key: String }
    struct ParseEditReq: Encodable { let raw: String; let column_type: String }
    struct FilterRowsReq: Encodable { let rows: [KnowledgeBaseRow]; let query: String }
    struct FilterGroupsReq: Encodable { let groups: [KnowledgeBaseBoardGroup]; let query: String }
    struct SortRowsReq: Encodable { let rows: [KnowledgeBaseRow]; let sort: KnowledgeBaseSort; let columns: [KnowledgeBaseColumn] }
    struct SelectOptionsReq: Encodable { let key: String; let rows: [KnowledgeBaseRow]; let board_columns: [String]? }
    struct GroupByOptionsReq: Encodable { let result: KnowledgeBaseQueryResult }
    struct ApplyCellUpdateReq: Encodable { let result: KnowledgeBaseQueryResult; let page_id: String; let key: String; let value: KnowledgeBaseValue? }
    struct MoveCardReq: Encodable { let result: KnowledgeBaseQueryResult; let row_id: String; let target_group_key: String; let group_by_field: String }
    struct CellUpdateForMoveReq: Encodable { let row_id: String; let target_group_key: String; let group_by_field: String }

    struct BoolResp: Decodable { let value: Bool }
    struct StringResp: Decodable { let value: String }
    struct OptValueResp: Decodable { let value: KnowledgeBaseValue? }
    struct OptDoubleResp: Decodable { let value: Double? }
    struct StringsResp: Decodable { let values: [String] }
    struct RowsResp: Decodable { let rows: [KnowledgeBaseRow] }
    struct GroupsResp: Decodable { let groups: [KnowledgeBaseBoardGroup] }

    static func viewMeta(_ viewType: KnowledgeBaseViewType) -> ViewTypeMetaResp {
        let json = knCoreCall(op: "bases.view_type_meta", inputJson: RustBridge.encode(ViewTypeReq(view_type: viewType.rawValue)))
        return RustBridge.decode(ViewTypeMetaResp.self, from: json)
            ?? ViewTypeMetaResp(label: "Table", sf_symbol: "tablecells")
    }

    static func buildPath(_ route: String, id: String? = nil) -> String {
        let json = knCoreCall(op: "bases.build_path", inputJson: RustBridge.encode(BasePathReq(route: route, id: id)))
        return RustBridge.decode(StringResp.self, from: json)?.value ?? "/knowledge/bases"
    }
}

// MARK: - Knowledge Bases Models

/// Dynamic JSON value for Knowledge Base properties, filters, and computed cells.
public typealias KnowledgeBaseValue = JSONValue

public enum KnowledgeBaseViewType: String, Codable, Sendable, CaseIterable, Hashable {
    case table
    case board
    case gallery

    public var label: String {
        KnowledgeBasesRust.viewMeta(self).label
    }

    public var sfSymbol: String {
        KnowledgeBasesRust.viewMeta(self).sf_symbol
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
        .get("/knowledge/bases")
    }

    /// GET /api/v1/knowledge/bases/{id}
    public static func getBase(id: String) -> APIRequest<KnowledgeBase> {
        .get(KnowledgeBasesRust.buildPath("base", id: id), template: "/knowledge/bases/{id}")
    }

    /// POST /api/v1/knowledge/bases
    public static func createBase(_ input: KnowledgeBaseInput) -> APIRequest<KnowledgeBase> {
        .post("/knowledge/bases", body: .json(input))
    }

    /// PUT /api/v1/knowledge/bases/{id}
    public static func updateBase(id: String, _ input: KnowledgeBaseInput) -> APIRequest<KnowledgeBase> {
        .put(KnowledgeBasesRust.buildPath("base", id: id), template: "/knowledge/bases/{id}", body: .json(input))
    }

    /// DELETE /api/v1/knowledge/bases/{id}
    public static func deleteBase(id: String) -> APIRequest<KnowledgeBaseDeleteResponse> {
        .delete(KnowledgeBasesRust.buildPath("base", id: id), template: "/knowledge/bases/{id}")
    }

    /// POST /api/v1/knowledge/bases/query
    public static func queryBase(
        spec: KnowledgeBaseSpec? = nil,
        raw: String? = nil
    ) -> APIRequest<KnowledgeBaseQueryResult> {
        .post("/knowledge/bases/query", body: .json(KnowledgeBaseQueryBody(spec: spec, raw: raw)))
    }

    /// GET /api/v1/knowledge/bases/{id}/rows
    public static func getBaseRows(id: String) -> APIRequest<KnowledgeBaseQueryResult> {
        .get(KnowledgeBasesRust.buildPath("base_rows", id: id), template: "/knowledge/bases/{id}/rows")
    }

    /// PATCH /api/v1/knowledge/bases/cells
    public static func updateCells(_ updates: [KnowledgeBaseCellUpdate]) -> APIRequest<KnowledgeBasePatchCellsResponse> {
        .patch("/knowledge/bases/cells", body: .json(KnowledgeBasePatchCellsBody(updates: updates)))
    }
}

// MARK: - Pure Domain Logic Helpers

public enum KnowledgeBaseLogic: Sendable {
    /// Whether a column can be edited inline via `PATCH /api/v1/knowledge/bases/cells`.
    public static func isEditableColumn(_ column: KnowledgeBaseColumn) -> Bool {
        let json = knCoreCall(
            op: "bases.is_editable_column",
            inputJson: RustBridge.encode(KnowledgeBasesRust.ColumnReq(column: column))
        )
        return RustBridge.decode(KnowledgeBasesRust.BoolResp.self, from: json)?.value ?? false
    }

    /// Resolves the value of a column for a given row, checking built-in fields, computed values, and frontmatter properties.
    public static func cellValue(for row: KnowledgeBaseRow, column: KnowledgeBaseColumn) -> KnowledgeBaseValue? {
        let json = knCoreCall(
            op: "bases.cell_value",
            inputJson: RustBridge.encode(KnowledgeBasesRust.CellValueReq(row: row, column: column))
        )
        return RustBridge.decode(KnowledgeBasesRust.OptValueResp.self, from: json)?.value
    }

    /// Formats a `KnowledgeBaseValue` into a clean display string for table cells and cards.
    public static func formatValue(_ value: KnowledgeBaseValue?) -> String {
        let json = knCoreCall(
            op: "bases.format_value",
            inputJson: RustBridge.encode(KnowledgeBasesRust.ValueReq(value: value))
        )
        return RustBridge.decode(KnowledgeBasesRust.StringResp.self, from: json)?.value ?? ""
    }

    /// Extracts a numeric value from a `KnowledgeBaseValue` when possible.
    public static func numericValue(_ value: KnowledgeBaseValue?) -> Double? {
        let json = knCoreCall(
            op: "bases.numeric_value",
            inputJson: RustBridge.encode(KnowledgeBasesRust.ValueReq(value: value))
        )
        return RustBridge.decode(KnowledgeBasesRust.OptDoubleResp.self, from: json)?.value
    }

    /// Extracts a boolean value from a `KnowledgeBaseValue`.
    public static func boolValue(_ value: KnowledgeBaseValue?) -> Bool {
        let json = knCoreCall(
            op: "bases.bool_value",
            inputJson: RustBridge.encode(KnowledgeBasesRust.ValueReq(value: value))
        )
        return RustBridge.decode(KnowledgeBasesRust.BoolResp.self, from: json)?.value ?? false
    }

    /// Extracts a list of tag strings from a `KnowledgeBaseValue`.
    public static func tagValues(_ value: KnowledgeBaseValue?) -> [String] {
        let json = knCoreCall(
            op: "bases.tag_values",
            inputJson: RustBridge.encode(KnowledgeBasesRust.ValueReq(value: value))
        )
        return RustBridge.decode(KnowledgeBasesRust.StringsResp.self, from: json)?.values ?? []
    }

    /// Extracts a 0...100 progress percentage for computed `target_pct` cells (if present).
    public static func targetPercentage(for row: KnowledgeBaseRow, columnKey: String = "target_pct") -> Double? {
        let json = knCoreCall(
            op: "bases.target_percentage",
            inputJson: RustBridge.encode(KnowledgeBasesRust.TargetPctReq(row: row, column_key: columnKey))
        )
        return RustBridge.decode(KnowledgeBasesRust.OptDoubleResp.self, from: json)?.value
    }

    /// Parses user-entered inline edit text according to the column type.
    /// Returns `nil` when the input is blank (indicating the property should be unset).
    public static func parseEditValue(_ raw: String, columnType: String) -> KnowledgeBaseValue? {
        let json = knCoreCall(
            op: "bases.parse_edit_value",
            inputJson: RustBridge.encode(KnowledgeBasesRust.ParseEditReq(raw: raw, column_type: columnType))
        )
        return RustBridge.decode(KnowledgeBasesRust.OptValueResp.self, from: json)?.value
    }

    /// Client-side quick search across title, path, folder, summary, tags, and property values.
    public static func filterRows(_ rows: [KnowledgeBaseRow], query: String) -> [KnowledgeBaseRow] {
        let json = knCoreCall(
            op: "bases.filter_rows",
            inputJson: RustBridge.encode(KnowledgeBasesRust.FilterRowsReq(rows: rows, query: query))
        )
        return RustBridge.decode(KnowledgeBasesRust.RowsResp.self, from: json)?.rows ?? rows
    }

    /// Client-side quick search applied across Kanban board groups, preserving group lanes.
    public static func filterGroups(_ groups: [KnowledgeBaseBoardGroup], query: String) -> [KnowledgeBaseBoardGroup] {
        let json = knCoreCall(
            op: "bases.filter_groups",
            inputJson: RustBridge.encode(KnowledgeBasesRust.FilterGroupsReq(groups: groups, query: query))
        )
        return RustBridge.decode(KnowledgeBasesRust.GroupsResp.self, from: json)?.groups ?? groups
    }

    /// Sorts rows by a column key and direction (`asc` / `desc`).
    public static func sortRows(
        _ rows: [KnowledgeBaseRow],
        by sort: KnowledgeBaseSort,
        columns: [KnowledgeBaseColumn] = []
    ) -> [KnowledgeBaseRow] {
        let json = knCoreCall(
            op: "bases.sort_rows",
            inputJson: RustBridge.encode(KnowledgeBasesRust.SortRowsReq(rows: rows, sort: sort, columns: columns))
        )
        return RustBridge.decode(KnowledgeBasesRust.RowsResp.self, from: json)?.rows ?? rows
    }

    /// Unique selectable values for a property across rows, plus any explicit `boardColumns`.
    public static func selectOptions(
        for key: String,
        in rows: [KnowledgeBaseRow],
        boardColumns: [String]? = nil
    ) -> [String] {
        let json = knCoreCall(
            op: "bases.select_options",
            inputJson: RustBridge.encode(KnowledgeBasesRust.SelectOptionsReq(key: key, rows: rows, board_columns: boardColumns))
        )
        return RustBridge.decode(KnowledgeBasesRust.StringsResp.self, from: json)?.values ?? []
    }

    /// Candidate `group_by` properties for Board view: `discoveredProperties` plus `"audience"` and `"folder"`.
    public static func groupByOptions(from result: KnowledgeBaseQueryResult) -> [String] {
        let json = knCoreCall(
            op: "bases.group_by_options",
            inputJson: RustBridge.encode(KnowledgeBasesRust.GroupByOptionsReq(result: result))
        )
        return RustBridge.decode(KnowledgeBasesRust.StringsResp.self, from: json)?.values ?? []
    }

    /// Optimistically updates a single frontmatter property on a row inside a `KnowledgeBaseQueryResult`.
    /// When `value == nil`, the property is removed. Also keeps `tags` and `groups` synchronized.
    public static func applyCellUpdate(
        to result: KnowledgeBaseQueryResult,
        pageId: String,
        key: String,
        value: KnowledgeBaseValue?
    ) -> KnowledgeBaseQueryResult {
        let json = knCoreCall(
            op: "bases.apply_cell_update",
            inputJson: RustBridge.encode(KnowledgeBasesRust.ApplyCellUpdateReq(
                result: result,
                page_id: pageId,
                key: key,
                value: value
            ))
        )
        return RustBridge.decode(KnowledgeBaseQueryResult.self, from: json) ?? result
    }

    /// Optimistically moves a Kanban card (`rowId`) to `targetGroupKey` and updates its `groupByField` property.
    /// Empty `targetGroupKey` unsets the property (moving the card to the uncategorized lane).
    public static func moveCard(
        in result: KnowledgeBaseQueryResult,
        rowId: String,
        toGroupKey targetGroupKey: String,
        groupByField: String
    ) -> KnowledgeBaseQueryResult {
        let json = knCoreCall(
            op: "bases.move_card",
            inputJson: RustBridge.encode(KnowledgeBasesRust.MoveCardReq(
                result: result,
                row_id: rowId,
                target_group_key: targetGroupKey,
                group_by_field: groupByField
            ))
        )
        return RustBridge.decode(KnowledgeBaseQueryResult.self, from: json) ?? result
    }

    /// Builds the `KnowledgeBaseCellUpdate` payload for moving a card to a Kanban lane.
    public static func cellUpdateForMove(
        rowId: String,
        toGroupKey targetGroupKey: String,
        groupByField: String
    ) -> KnowledgeBaseCellUpdate {
        let json = knCoreCall(
            op: "bases.cell_update_for_move",
            inputJson: RustBridge.encode(KnowledgeBasesRust.CellUpdateForMoveReq(
                row_id: rowId,
                target_group_key: targetGroupKey,
                group_by_field: groupByField
            ))
        )
        return RustBridge.decode(KnowledgeBaseCellUpdate.self, from: json)
            ?? KnowledgeBaseCellUpdate(pageId: rowId, set: nil, unset: [groupByField])
    }
}
