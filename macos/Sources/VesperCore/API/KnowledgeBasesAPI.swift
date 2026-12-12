import Foundation
import VesperClient

private enum KnowledgeBasesRust {
    static func encodeJSON<T: Encodable>(_ value: T) -> String {
        guard let data = try? JSONEncoder().encode(value),
              let str = String(data: data, encoding: .utf8)
        else { return "null" }
        return str
    }

    static func decodeJSON<T: Decodable>(_ type: T.Type, from json: String) -> T? {
        guard let data = json.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(type, from: data)
    }

    static func viewMeta(_ viewType: KnowledgeBaseViewType) -> KnBaseViewTypeMeta {
        knBaseViewTypeMeta(viewType: viewType.rawValue)
    }
}

// MARK: - Knowledge Bases Models

/// Dynamic JSON value for Knowledge Base properties, filters, and computed cells.
public typealias KnowledgeBaseValue = JSONValue

extension KnowledgeBaseViewType {
    public var label: String { KnowledgeBasesRust.viewMeta(self).label }
    public var sfSymbol: String { KnowledgeBasesRust.viewMeta(self).sfSymbol }
}

extension KnowledgeBaseColumn: Identifiable {
    public var id: String { key }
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
}

// MARK: - Request & Response Wrappers

public struct KnowledgeBaseListResponse: Codable, Sendable, Equatable {
    public var bases: [KnowledgeBase]

    public init(bases: [KnowledgeBase] = []) {
        self.bases = bases
    }
}

public struct KnowledgeBaseInput: Sendable, Equatable {
    public var name: String
    public var description: String?
    public var folder: String?
    public var viewType: KnowledgeBaseViewType?
    public var spec: KnowledgeBaseSpec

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

public struct KnowledgeBaseCellUpdate: Sendable, Equatable, Hashable {
    public var pageId: String
    public var set: [String: KnowledgeBaseValue]?
    public var unset: [String]?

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

public struct KnowledgeBasePatchCellsResponse: Sendable, Equatable {
    public var updated: [KnowledgeBaseRow]

    public init(updated: [KnowledgeBaseRow] = []) {
        self.updated = updated
    }
}

// MARK: - API Operations (Rust `vesper-client-api` + QueryStore shim)

public enum KnowledgeBasesAPI {
    public static let invalidation = QueryInvalidation(prefixes: [["knowledge"], ["wiki"], ["artifacts"]])

    /// GET /api/v1/knowledge/bases (QueryStore shim)
    public static func listBases() -> APIRequest<KnowledgeBaseListResponse> {
        .get("/knowledge/bases")
    }

    /// GET /api/v1/knowledge/bases/{id}
    public static func getBase(id: String, using client: APIClient) async throws -> KnowledgeBase {
        let res = try await apiBasesGet(config: client.rustSessionConfig, transport: client.asRustTransport(), id: id)
        return mapBase(res)
    }

    /// POST /api/v1/knowledge/bases
    public static func createBase(_ input: KnowledgeBaseInput, using client: APIClient) async throws -> KnowledgeBase {
        let res = try await apiBasesCreate(
            config: client.rustSessionConfig,
            transport: client.asRustTransport(),
            input: mapInputToApi(input)
        )
        return mapBase(res)
    }

    /// PUT /api/v1/knowledge/bases/{id}
    public static func updateBase(id: String, _ input: KnowledgeBaseInput, using client: APIClient) async throws -> KnowledgeBase {
        let res = try await apiBasesUpdate(
            config: client.rustSessionConfig,
            transport: client.asRustTransport(),
            id: id,
            input: mapInputToApi(input)
        )
        return mapBase(res)
    }

    /// DELETE /api/v1/knowledge/bases/{id}
    @discardableResult
    public static func deleteBase(id: String, using client: APIClient) async throws -> ApiKnowledgeBaseDeleteResponse {
        try await apiBasesDelete(config: client.rustSessionConfig, transport: client.asRustTransport(), id: id)
    }

    /// POST /api/v1/knowledge/bases/query
    public static func queryBase(
        spec: KnowledgeBaseSpec? = nil,
        raw: String? = nil,
        using client: APIClient
    ) async throws -> KnowledgeBaseQueryResult {
        let body = ApiKnowledgeBaseQueryBody(spec: spec.map(mapSpecToApi), raw: raw)
        let res = try await apiBasesQuery(config: client.rustSessionConfig, transport: client.asRustTransport(), body: body)
        return mapQueryResult(res)
    }

    /// GET /api/v1/knowledge/bases/{id}/rows
    public static func getBaseRows(id: String, using client: APIClient) async throws -> KnowledgeBaseQueryResult {
        let res = try await apiBasesGetRows(config: client.rustSessionConfig, transport: client.asRustTransport(), id: id)
        return mapQueryResult(res)
    }

    /// PATCH /api/v1/knowledge/bases/cells
    public static func updateCells(
        _ updates: [KnowledgeBaseCellUpdate],
        using client: APIClient
    ) async throws -> KnowledgeBasePatchCellsResponse {
        let res = try await apiBasesUpdateCells(
            config: client.rustSessionConfig,
            transport: client.asRustTransport(),
            updates: updates.map(mapCellUpdateToApi)
        )
        return KnowledgeBasePatchCellsResponse(updated: res.updated.map(mapRow))
    }

    // MARK: - Mapping Helpers

    private static func mapSpecToApi(_ s: KnowledgeBaseSpec) -> ApiKnowledgeBaseSpec {
        ApiKnowledgeBaseSpec(
            folder: s.folder,
            tag: s.tag,
            audience: s.audience,
            text: s.text,
            kind: s.kind,
            includeAgent: s.includeAgent,
            view: s.view?.rawValue,
            filters: s.filters?.map {
                ApiKnowledgeBaseFilter(field: $0.field, op: $0.op, valueJson: $0.value.map(KnowledgeBasesRust.encodeJSON))
            },
            sort: s.sort?.map { ApiKnowledgeBaseSort(field: $0.field, dir: $0.dir) },
            columns: s.columns?.map {
                ApiKnowledgeBaseColumn(
                    key: $0.key, label: $0.label, colType: $0.type,
                    formula: $0.formula, width: $0.width.map(Int64.init), hidden: $0.hidden
                )
            },
            groupBy: s.groupBy,
            boardColumns: s.boardColumns,
            coverProperty: s.coverProperty,
            limit: s.limit.map(Int64.init)
        )
    }

    private static func mapSpec(_ s: ApiKnowledgeBaseSpec) -> KnowledgeBaseSpec {
        KnowledgeBaseSpec(
            folder: s.folder,
            tag: s.tag,
            audience: s.audience,
            text: s.text,
            kind: s.kind,
            includeAgent: s.includeAgent,
            view: s.view.flatMap(KnowledgeBaseViewType.init(rawValue:)),
            filters: s.filters?.map {
                KnowledgeBaseFilter(
                    field: $0.field,
                    op: $0.op,
                    value: $0.valueJson.flatMap { KnowledgeBasesRust.decodeJSON(KnowledgeBaseValue.self, from: $0) }
                )
            },
            sort: s.sort?.map { KnowledgeBaseSort(field: $0.field, dir: $0.dir) },
            columns: s.columns?.map {
                KnowledgeBaseColumn(
                    key: $0.key, label: $0.label, type: $0.colType,
                    formula: $0.formula, width: $0.width.map(Int.init), hidden: $0.hidden
                )
            },
            groupBy: s.groupBy,
            boardColumns: s.boardColumns,
            coverProperty: s.coverProperty,
            limit: s.limit.map(Int.init)
        )
    }

    private static func mapInputToApi(_ input: KnowledgeBaseInput) -> ApiKnowledgeBaseInput {
        ApiKnowledgeBaseInput(
            name: input.name,
            description: input.description,
            folder: input.folder,
            viewType: input.viewType?.rawValue,
            spec: mapSpecToApi(input.spec)
        )
    }

    private static func mapBase(_ b: ApiKnowledgeBase) -> KnowledgeBase {
        KnowledgeBase(
            id: b.id,
            name: b.name,
            description: b.description,
            folder: b.folder,
            viewType: KnowledgeBaseViewType(rawValue: b.viewType) ?? .table,
            spec: mapSpec(b.spec),
            createdAt: b.createdAt,
            updatedAt: b.updatedAt
        )
    }

    private static func mapRow(_ r: ApiKnowledgeBaseRow) -> KnowledgeBaseRow {
        KnowledgeBaseRow(
            id: r.id,
            title: r.title,
            path: r.path,
            folder: r.folder,
            audience: r.audience,
            summary: r.summary,
            kind: r.kind,
            properties: KnowledgeBasesRust.decodeJSON([String: KnowledgeBaseValue].self, from: r.propertiesJson) ?? [:],
            computed: KnowledgeBasesRust.decodeJSON([String: KnowledgeBaseValue].self, from: r.computedJson) ?? [:],
            tags: r.tags,
            wordCount: Int(r.wordCount),
            pending: Int(r.pending),
            unresolved: Int(r.unresolved),
            coverUrl: r.coverUrl,
            updatedAt: r.updatedAt,
            versionId: r.versionId
        )
    }

    private static func mapQueryResult(_ res: ApiKnowledgeBaseQueryResult) -> KnowledgeBaseQueryResult {
        KnowledgeBaseQueryResult(
            baseId: res.baseId,
            name: res.name,
            viewType: KnowledgeBaseViewType(rawValue: res.viewType) ?? .table,
            spec: mapSpec(res.spec),
            columns: res.columns.map {
                KnowledgeBaseColumn(
                    key: $0.key, label: $0.label, type: $0.colType,
                    formula: $0.formula, width: $0.width.map(Int.init), hidden: $0.hidden
                )
            },
            discoveredProperties: res.discoveredProperties,
            rows: res.rows.map(mapRow),
            groups: res.groups.map {
                KnowledgeBaseBoardGroup(key: $0.key, label: $0.label, count: Int($0.count), rows: $0.rows.map(mapRow))
            },
            total: Int(res.total),
            hasMore: res.hasMore
        )
    }

    private static func mapCellUpdateToApi(_ u: KnowledgeBaseCellUpdate) -> ApiKnowledgeBaseCellUpdate {
        ApiKnowledgeBaseCellUpdate(
            pageId: u.pageId,
            setJson: u.set.map(KnowledgeBasesRust.encodeJSON),
            unset: u.unset
        )
    }
}

// MARK: - Pure Domain Logic Helpers

public enum KnowledgeBaseLogic: Sendable {
    /// Whether a column can be edited inline via `PATCH /api/v1/knowledge/bases/cells`.
    public static func isEditableColumn(_ column: KnowledgeBaseColumn) -> Bool {
        knBaseIsEditableColumn(key: column.key, colType: column.type)
    }

    /// Resolves the value of a column for a given row, checking built-in fields, computed values, and frontmatter properties.
    public static func cellValue(for row: KnowledgeBaseRow, column: KnowledgeBaseColumn) -> KnowledgeBaseValue? {
        guard let json = knBaseCellValue(
            rowJson: KnowledgeBasesRust.encodeJSON(row),
            colKey: column.key,
            colType: column.type
        ) else { return nil }
        return KnowledgeBasesRust.decodeJSON(KnowledgeBaseValue.self, from: json)
    }

    /// Formats a `KnowledgeBaseValue` into a clean display string for table cells and cards.
    public static func formatValue(_ value: KnowledgeBaseValue?) -> String {
        knBaseFormatValue(valueJson: value.map(KnowledgeBasesRust.encodeJSON))
    }

    /// Extracts a numeric value from a `KnowledgeBaseValue` when possible.
    public static func numericValue(_ value: KnowledgeBaseValue?) -> Double? {
        knBaseNumericValue(valueJson: value.map(KnowledgeBasesRust.encodeJSON))
    }

    /// Extracts a boolean value from a `KnowledgeBaseValue`.
    public static func boolValue(_ value: KnowledgeBaseValue?) -> Bool {
        knBaseBoolValue(valueJson: value.map(KnowledgeBasesRust.encodeJSON))
    }

    /// Extracts a list of tag strings from a `KnowledgeBaseValue`.
    public static func tagValues(_ value: KnowledgeBaseValue?) -> [String] {
        knBaseTagValues(valueJson: value.map(KnowledgeBasesRust.encodeJSON))
    }

    /// Extracts a 0...100 progress percentage for computed `target_pct` cells (if present).
    public static func targetPercentage(for row: KnowledgeBaseRow, columnKey: String = "target_pct") -> Double? {
        knBaseTargetPercentage(rowJson: KnowledgeBasesRust.encodeJSON(row), columnKey: columnKey)
    }

    /// Parses user-entered inline edit text according to the column type.
    /// Returns `nil` when the input is blank (indicating the property should be unset).
    public static func parseEditValue(_ raw: String, columnType: String) -> KnowledgeBaseValue? {
        guard let json = knBaseParseEditValue(raw: raw, columnType: columnType) else { return nil }
        return KnowledgeBasesRust.decodeJSON(KnowledgeBaseValue.self, from: json)
    }

    /// Client-side quick search across title, path, folder, summary, tags, and property values.
    public static func filterRows(_ rows: [KnowledgeBaseRow], query: String) -> [KnowledgeBaseRow] {
        let out = knBaseFilterRows(rowsJson: KnowledgeBasesRust.encodeJSON(rows), query: query)
        return KnowledgeBasesRust.decodeJSON([KnowledgeBaseRow].self, from: out) ?? rows
    }

    /// Client-side quick search applied across Kanban board groups, preserving group lanes.
    public static func filterGroups(_ groups: [KnowledgeBaseBoardGroup], query: String) -> [KnowledgeBaseBoardGroup] {
        let out = knBaseFilterGroups(groupsJson: KnowledgeBasesRust.encodeJSON(groups), query: query)
        return KnowledgeBasesRust.decodeJSON([KnowledgeBaseBoardGroup].self, from: out) ?? groups
    }

    /// Sorts rows by a column key and direction (`asc` / `desc`).
    public static func sortRows(
        _ rows: [KnowledgeBaseRow],
        by sort: KnowledgeBaseSort,
        columns: [KnowledgeBaseColumn] = []
    ) -> [KnowledgeBaseRow] {
        let out = knBaseSortRows(
            rowsJson: KnowledgeBasesRust.encodeJSON(rows),
            sortField: sort.field,
            sortDir: sort.dir,
            columns: columns.map {
                KnBaseColumn(
                    key: $0.key, label: $0.label, colType: $0.type,
                    formula: $0.formula, width: $0.width.map(Int64.init), hidden: $0.hidden
                )
            }
        )
        return KnowledgeBasesRust.decodeJSON([KnowledgeBaseRow].self, from: out) ?? rows
    }

    /// Unique selectable values for a property across rows, plus any explicit `boardColumns`.
    public static func selectOptions(
        for key: String,
        in rows: [KnowledgeBaseRow],
        boardColumns: [String]? = nil
    ) -> [String] {
        knBaseSelectOptions(key: key, rowsJson: KnowledgeBasesRust.encodeJSON(rows), boardColumns: boardColumns)
    }

    /// Candidate `group_by` properties for Board view: `discoveredProperties` plus `"audience"` and `"folder"`.
    public static func groupByOptions(from result: KnowledgeBaseQueryResult) -> [String] {
        knBaseGroupByOptions(discoveredProperties: result.discoveredProperties)
    }

    /// Optimistically updates a single frontmatter property on a row inside a `KnowledgeBaseQueryResult`.
    /// When `value == nil`, the property is removed. Also keeps `tags` and `groups` synchronized.
    public static func applyCellUpdate(
        to result: KnowledgeBaseQueryResult,
        pageId: String,
        key: String,
        value: KnowledgeBaseValue?
    ) -> KnowledgeBaseQueryResult {
        let out = knBaseApplyCellUpdate(
            resultJson: KnowledgeBasesRust.encodeJSON(result),
            pageId: pageId,
            key: key,
            valueJson: value.map(KnowledgeBasesRust.encodeJSON)
        )
        return KnowledgeBasesRust.decodeJSON(KnowledgeBaseQueryResult.self, from: out) ?? result
    }

    /// Optimistically moves a Kanban card (`rowId`) to `targetGroupKey` and updates its `groupByField` property.
    /// Empty `targetGroupKey` unsets the property (moving the card to the uncategorized lane).
    public static func moveCard(
        in result: KnowledgeBaseQueryResult,
        rowId: String,
        toGroupKey targetGroupKey: String,
        groupByField: String
    ) -> KnowledgeBaseQueryResult {
        let out = knBaseMoveCard(
            resultJson: KnowledgeBasesRust.encodeJSON(result),
            rowId: rowId,
            targetGroupKey: targetGroupKey,
            groupByField: groupByField
        )
        return KnowledgeBasesRust.decodeJSON(KnowledgeBaseQueryResult.self, from: out) ?? result
    }

    /// Builds the `KnowledgeBaseCellUpdate` payload for moving a card to a Kanban lane.
    public static func cellUpdateForMove(
        rowId: String,
        toGroupKey targetGroupKey: String,
        groupByField: String
    ) -> KnowledgeBaseCellUpdate {
        let u = knBaseCellUpdateForMove(rowId: rowId, targetGroupKey: targetGroupKey, groupByField: groupByField)
        let setDict: [String: KnowledgeBaseValue]? = if let k = u.setKey, let v = u.setValue {
            [k: .string(v)]
        } else {
            nil
        }
        return KnowledgeBaseCellUpdate(pageId: u.pageId, set: setDict, unset: u.unset)
    }
}
